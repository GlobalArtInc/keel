use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use keel::sdk::Registrar;
use keel::sdk::prelude::*;
use keel::types::Envelope;
use keel::{Running, Runtime};
use keel_host::api::{HostExecutor, Origin};
use keel_host_agent::{Agent, Operation, Policy};
use keel_kernel::socket::Client;
use keel_testkit::{PIPE_PROTOCOL, PipeFrame, TestDatabase, TestPipe};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, RootCertStore};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;

const OPEN: &str = "probe.console.open";
const CONSOLE: &str = "probe.console";
const BYE: &[u8] = b"bye";
const GRANTED: &str = "{ probe: {} }";
const WITHHELD: &str = "{}";
const FRAME: usize = 64 * 1024;
const MEGABYTE: usize = 1024 * 1024;
const PATIENCE: Duration = Duration::from_secs(30);

static PROBE: ModuleDef = ModuleDef {
    id: "probe",
    version: "0.1.0",
    sdk: keel::sdk::VERSION,
    requires: &["host"],
    migrations: None,
    init,
};

fn init(r: &mut Registrar) -> Result<()> {
    r.require::<dyn HostExecutor>().pipe(
        function::<Value, PipeTicket>(OPEN)
            .level(Level::User)
            .unowned(),
        |call: Call<Value>| async move {
            let executor = call.require::<dyn HostExecutor>()?;
            let origin = Origin::new("probe", call.principal(), call.request_id());
            let host = executor.on(origin);
            let (_, stream) = host.stream::<_, Value>(CONSOLE, &json!({})).await?;
            Ok(stream)
        },
    );
    Ok(())
}

type Ends = mpsc::UnboundedReceiver<io::Result<()>>;

struct Node {
    dir: TempDir,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

struct Site {
    node: Node,
    database: TestDatabase,
    running: Running,
    ends: Ends,
    account: Value,
    bearer: String,
}

fn echo(mut machine: UnixStream, ended: mpsc::UnboundedSender<io::Result<()>>) {
    let mut buffer = vec![0; FRAME];
    let end = loop {
        match machine.read(&mut buffer) {
            Ok(0) => break Ok(()),
            Ok(read) if &buffer[..read] == BYE => return,
            Ok(read) => {
                if let Err(error) = machine.write_all(&buffer[..read]) {
                    break Err(error);
                }
            }
            Err(error) => break Err(error),
        }
    };
    ended.send(end).ok();
}

async fn node(classes: &str) -> (Node, Ends) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("agent.yaml");
    let policy = format!(
        "policy:\n  products:\n    probe: {{ drop_in_prefix: keel-probe-, classes: {classes} }}\n"
    );
    std::fs::write(&path, policy).expect("the policy is written");
    let (ended, ends) = mpsc::unbounded_channel();
    let console = Operation::stream(CONSOLE, "probe", move |_, _| {
        let (near, far) = UnixStream::pair().expect("a pair of sockets");
        let ended = ended.clone();
        std::thread::spawn(move || echo(far, ended));
        Ok((json!({}), OwnedFd::from(near)))
    });
    let policy = Policy::load(&path).expect("the policy loads");
    let uid = nix::unistd::getuid().as_raw();
    let bound = Agent::new(policy, uid, dir.path().join("templates"))
        .extend(vec![console], Vec::new())
        .expect("the operation registers")
        .bind(&dir.path().join("agent.sock"))
        .await
        .expect("the agent binds");
    let (stop, stopped) = oneshot::channel::<()>();
    let task = tokio::spawn(bound.serve(async move {
        stopped.await.ok();
    }));
    (Node { dir, stop, task }, ends)
}

async fn owner_call(running: &Running, func: &str, params: Value, run_as: Option<&str>) -> Value {
    let mut client = Client::connect(running.socket())
        .await
        .expect("the socket accepts the owner");
    let envelope = client
        .call_as(func, params, run_as, Default::default())
        .await
        .expect("the socket answers");
    match envelope {
        Envelope::Ok { data, .. } => data,
        Envelope::Err { error } => panic!("{func} failed: {error:?}"),
    }
}

async fn site(classes: &str) -> Site {
    let (node, ends) = node(classes).await;
    let database = TestDatabase::create().await;
    let mut config = database.config();
    config.listen = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    config.socket = node.dir.path().join("run").join("core.sock");
    config.data_dir = node.dir.path().join("lib");
    config.sections.insert(
        "host".to_owned(),
        json!({ "socket": node.dir.path().join("agent.sock") }),
    );
    let running = Runtime::new()
        .module(&keel_system::auth::MODULE)
        .module(&keel_host::MODULE)
        .module(&PROBE)
        .start(&config)
        .await
        .expect("the site starts");
    let account = owner_call(
        &running,
        "keel.account.create",
        json!({ "kind": "user" }),
        None,
    )
    .await["id"]
        .clone();
    owner_call(
        &running,
        "keel.principal.create",
        json!({ "login": "alice", "level": "user", "account": account }),
        None,
    )
    .await;
    let created = owner_call(
        &running,
        "auth.token.create",
        json!({ "name": "console" }),
        Some("alice"),
    )
    .await;
    let bearer = format!("Bearer {}", created["token"].as_str().expect("a token"));
    Site {
        node,
        database,
        running,
        ends,
        account,
        bearer,
    }
}

fn trusting(running: &Running) -> (reqwest::Certificate, TlsConnector) {
    let pem = running.tls().certificate_pem().as_bytes();
    let certificate = reqwest::Certificate::from_pem(pem).expect("the certificate parses");
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from_pem_slice(pem).expect("the certificate parses"))
        .expect("the certificate is a root");
    let mut config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    (certificate, TlsConnector::from(Arc::new(config)))
}

impl Site {
    async fn call_open(&self) -> (u16, Value) {
        let (certificate, _) = trusting(&self.running);
        let response = reqwest::Client::builder()
            .no_proxy()
            .tls_certs_only([certificate])
            .timeout(PATIENCE)
            .build()
            .expect("a client")
            .post(self.running.url(&format!("/api/v1/call/{OPEN}")))
            .header("authorization", &self.bearer)
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .expect("the call is answered");
        let status = response.status().as_u16();
        (status, response.json().await.expect("a JSON body"))
    }

    async fn pipe(&self) -> TestPipe {
        let (status, body) = self.call_open().await;
        assert_eq!(status, 200, "{body}");
        let ticket = body["data"]["ticket"].as_str().expect("a ticket");
        let path = body["data"]["path"].as_str().expect("a path");
        let (_, connector) = trusting(&self.running);
        let address = self.running.http_addr();
        let tcp = TcpStream::connect(address).await.expect("the port accepts");
        let tls = connector
            .connect(ServerName::from(address.ip()), tcp)
            .await
            .expect("the certificate of the installation is trusted");
        let offered = format!("{PIPE_PROTOCOL}, {ticket}");
        let headers = [
            ("authorization", self.bearer.as_str()),
            ("sec-websocket-protocol", offered.as_str()),
        ];
        TestPipe::connect_over(tls, path, &headers)
            .await
            .expect("the ticket opens the stream")
    }

    async fn finish(self) {
        self.running.stop().await.expect("the site stops");
        self.node.stop.send(()).expect("the agent still serves");
        self.node.task.await.expect("the agent stops");
        self.database.finish().await;
    }
}

async fn ended(ends: &mut Ends) {
    tokio::time::timeout(PATIENCE, ends.recv())
        .await
        .expect("the operation sees the end of the stream")
        .expect("the agent still holds the operation")
        .expect("the stream ends without an error");
}

async fn echoed(pipe: &mut TestPipe, sent: &[u8]) {
    pipe.send(sent).await;
    let mut heard = Vec::with_capacity(sent.len());
    while heard.len() < sent.len() {
        match pipe.next().await {
            PipeFrame::Bytes(bytes) => heard.extend(bytes),
            other => panic!("the stream ended after {} bytes: {other:?}", heard.len()),
        }
    }
    assert!(heard == sent, "{} bytes came back changed", heard.len());
}

fn closed(code: u16, reason: &str) -> PipeFrame {
    PipeFrame::Closed {
        code,
        reason: reason.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_megabyte_crosses_tls_the_kernel_and_the_agent_both_ways() {
    let mut site = site(GRANTED).await;
    let mut pipe = site.pipe().await;
    let sent: Vec<u8> = (0..MEGABYTE).map(|at| (at % 251) as u8).collect();
    for frame in sent.chunks(FRAME) {
        echoed(&mut pipe, frame).await;
    }
    pipe.close().await;
    ended(&mut site.ends).await;
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_closes_an_open_stream_as_draining_and_the_operation_sees_its_end() {
    let mut site = site(GRANTED).await;
    let mut pipe = site.pipe().await;
    echoed(&mut pipe, b"uptime").await;
    let (stopped, frame) = tokio::join!(site.running.stop(), pipe.next());
    stopped.expect("the site stops");
    assert_eq!(frame, closed(1012, "draining"));
    ended(&mut site.ends).await;
    site.node.stop.send(()).expect("the agent still serves");
    site.node.task.await.expect("the agent stops");
    site.database.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_operation_that_closes_its_end_closes_the_stream_as_done() {
    let site = site(GRANTED).await;
    let mut pipe = site.pipe().await;
    echoed(&mut pipe, b"uptime").await;
    pipe.send(BYE).await;
    assert_eq!(pipe.next().await, closed(1000, "done"));
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_class_the_policy_does_not_grant_refuses_the_call_and_hands_out_no_ticket() {
    let site = site(WITHHELD).await;
    let (status, body) = site.call_open().await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["error"]["key"], "host.error.policy", "{body}");
    assert_eq!(body.get("data"), None, "{body}");
    site.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn suspending_the_account_closes_its_open_stream_as_expired_without_waiting_for_the_recheck()
{
    let mut site = site(GRANTED).await;
    let mut pipe = site.pipe().await;
    echoed(&mut pipe, b"uptime").await;
    owner_call(
        &site.running,
        "keel.account.suspend",
        json!({ "id": site.account }),
        None,
    )
    .await;
    assert_eq!(pipe.next().await, closed(4001, "expired"));
    ended(&mut site.ends).await;
    site.finish().await;
}
