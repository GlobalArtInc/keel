use std::sync::OnceLock;
use std::time::Duration;

use keel_sdk::prelude::*;
use keel_sdk::system::{NodeCall, NodeLinks, NodeRoute};

use crate::api::{HostExecutor, Origin};
use crate::config::Target;
use crate::frame::{self, ERROR_UNREACHABLE, failure, undone};
use crate::local::{LONG_WAIT, Local, wait_of};
use crate::remote::{Remote, Turns};
use crate::term::Term;

pub(crate) struct Routed {
    local: Arc<Local>,
    links: OnceLock<Option<Arc<dyn NodeLinks>>>,
    turns: Turns,
}

impl Routed {
    pub(crate) fn new(local: Arc<Local>) -> Self {
        Self {
            local,
            links: OnceLock::new(),
            turns: Turns::default(),
        }
    }

    pub(crate) fn attach(&self, target: Target, links: Option<Arc<dyn NodeLinks>>) -> bool {
        self.links.set(links).is_ok() && self.local.attach(target)
    }

    async fn route<'a>(
        &'a self,
        term: Term,
        origin: &'a Origin,
        node: &'a Id,
        op: &'a str,
        args: &Value,
        call: NodeCall,
    ) -> Result<Option<Remote<'a>>> {
        let id = self.local.next_id();
        let line = frame::request(id, origin, Some(node), op, args)?;
        let whom = format!("the node {node}");
        let unreachable = |detail: &str| {
            let error = failure(ERROR_UNREACHABLE, format!("{whom}: {detail}"));
            undone(error, origin)
        };
        let Some(links) = self.links.get().and_then(Option::as_ref) else {
            return Err(unreachable("this panel is linked to no other node"));
        };
        let route = term
            .within(op, &whom, links.open(node, op, args, call))
            .await
            .flatten()
            .map_err(|error| undone(error, origin))?;
        match route {
            NodeRoute::Local => Ok(None),
            NodeRoute::Remote { stream, other } => Ok(Some(Remote {
                origin,
                node,
                op,
                id,
                line,
                stream,
                other,
                turns: &self.turns,
            })),
            _ => Err(unreachable(
                "the way to it is of a kind the host module does not know",
            )),
        }
    }

    async fn executed(
        &self,
        origin: &Origin,
        node: &Id,
        op: &str,
        args: Value,
        wait: impl FnOnce(&Target, &Value) -> Duration,
    ) -> Result<Value> {
        let target = self.local.target(origin)?;
        let (way, term) = (Term::of(target.timeout), Term::of(wait(target, &args)));
        let route = self.route(way, origin, node, op, &args, NodeCall::Answer);
        match route.await? {
            Some(remote) => remote.execute(term).await,
            None => self.local.ask(target, term, origin, op, args).await,
        }
    }
}

#[async_trait]
impl HostExecutor for Routed {
    async fn execute(&self, origin: &Origin, op: &str, args: Value) -> Result<Value> {
        let Some(node) = origin.node() else {
            return self.local.execute(origin, op, args).await;
        };
        let wait = |target: &Target, args: &Value| wait_of(target, op, args);
        self.executed(origin, node, op, args, wait).await
    }

    async fn execute_long(&self, origin: &Origin, op: &str, args: Value) -> Result<Value> {
        let Some(node) = origin.node() else {
            return self.local.execute_long(origin, op, args).await;
        };
        self.executed(origin, node, op, args, |_, _| LONG_WAIT)
            .await
    }

    async fn open(&self, origin: &Origin, op: &str, args: Value) -> Result<(Value, ByteStream)> {
        let Some(node) = origin.node() else {
            return self.local.open(origin, op, args).await;
        };
        let target = self.local.target(origin)?;
        let term = Term::of(target.timeout);
        let route = self.route(term, origin, node, op, &args, NodeCall::Stream);
        match route.await? {
            Some(remote) => remote.open(term).await,
            None => self.local.hand(target, term, origin, op, args).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use keel_sdk::serde_json;
    use keel_testkit::FakeNodes;
    use tokio::io::{
        AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, copy, split,
    };
    use tokio::net::UnixListener;
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
    use tokio::time::{sleep, timeout};

    use super::*;
    use crate::api::testing::origin;

    const HERE: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z1";
    const THERE: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z2";
    const ELSEWHERE: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z3";
    const PATIENCE: Duration = Duration::from_secs(20);
    const LIMIT: Duration = Duration::from_millis(200);
    const WINDOW: usize = 1024;
    const SHORT: usize = 64 * 1024;
    const MIB: usize = 1024 * 1024;

    type Far = BufReader<DuplexStream>;

    struct Wires {
        far: UnboundedSender<Far>,
        opens_after: Duration,
        other: Option<&'static str>,
    }

    struct Refusing(&'static str);

    fn id(text: &str) -> Id {
        text.parse().unwrap()
    }

    fn attached(socket: &Path, limit: Duration, links: Option<Arc<dyn NodeLinks>>) -> Routed {
        let routed = Routed::new(Arc::default());
        let target = Target {
            socket: socket.to_owned(),
            timeout: limit,
        };
        assert!(routed.attach(target, links));
        routed
    }

    fn wired(
        limit: Duration,
        opens_after: Duration,
        other: Option<&'static str>,
    ) -> (Routed, UnboundedReceiver<Far>) {
        let (far, opened) = unbounded_channel();
        let links = Wires {
            far,
            opens_after,
            other,
        };
        let socket = Path::new("/nonexistent/agent.sock");
        (attached(socket, limit, Some(Arc::new(links))), opened)
    }

    async fn asked(routed: &Routed, node: &str) -> Result<Value> {
        given(routed, node, &json!({})).await
    }

    async fn given(routed: &Routed, node: &str, args: &Value) -> Result<Value> {
        let executor: &dyn HostExecutor = routed;
        let host = executor.node(id(node)).on(origin());
        host.op("probe.look", args).await
    }

    fn done(request: &Value) -> String {
        format!("{{\"id\":{},\"ok\":true}}\n", request["id"])
    }

    async fn request(opened: &mut UnboundedReceiver<Far>) -> (Far, Value) {
        let mut far = opened.recv().await.unwrap();
        let mut line = String::new();
        far.read_line(&mut line).await.unwrap();
        (far, serde_json::from_str(&line).unwrap())
    }

    async fn answered(answer: &str, other: Option<&'static str>) -> (Result<Value>, usize) {
        let (routed, mut opened) = wired(PATIENCE, Duration::ZERO, other);
        let node = async {
            let (mut far, request) = request(&mut opened).await;
            let answer = answer.replace("ID", &request["id"].to_string());
            let mut taken = 0;
            while taken < answer.len() {
                match far.write(&answer.as_bytes()[taken..]).await {
                    Ok(written) => taken += written,
                    Err(_) => break,
                }
            }
            taken
        };
        tokio::join!(asked(&routed, THERE), node)
    }

    fn refusal(key: &str, detail: &str) -> String {
        json!({ "id": "ID", "ok": false, "error": { "key": key, "detail": detail } })
            .to_string()
            .replace("\"ID\"", "ID")
            + "\n"
    }

    fn assert_failed(error: &KeelError, key: &str, outcome: Option<&str>) {
        assert_eq!(error.key(), key, "{error}");
        assert_eq!(error.params()["node"], THERE, "{error}");
        let told = error.params().get("outcome").and_then(Value::as_str);
        assert_eq!(told, outcome, "{error}");
    }

    #[async_trait]
    impl NodeLinks for Wires {
        async fn open(&self, _: &Id, _: &str, _: &Value, _: NodeCall) -> Result<NodeRoute> {
            sleep(self.opens_after).await;
            let (near, far) = tokio::io::duplex(WINDOW);
            self.far.send(BufReader::new(far)).ok();
            Ok(NodeRoute::Remote {
                stream: ByteStream::new(near),
                other: self.other.map(str::to_owned),
            })
        }
    }

    #[async_trait]
    impl NodeLinks for Refusing {
        async fn open(&self, _: &Id, _: &str, _: &Value, _: NodeCall) -> Result<NodeRoute> {
            Err(KeelError::unavailable(self.0))
        }
    }

    #[tokio::test]
    async fn a_call_reaches_the_agent_of_this_host_without_a_number_and_a_node_with_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("agent.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let agent = tokio::spawn(async move {
            let mut nodes = Vec::new();
            while nodes.len() < 3 {
                let mut stream = BufReader::new(listener.accept().await.unwrap().0);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                let answer = done(&request);
                stream.write_all(answer.as_bytes()).await.unwrap();
                nodes.push(request.get("node").cloned());
            }
            nodes
        });
        let nodes = FakeNodes::new();
        nodes.local(id(HERE));
        nodes.plug(id(THERE), &socket);
        let routed = attached(&socket, PATIENCE, Some(Arc::new(nodes)));
        let executor: &dyn HostExecutor = &routed;
        let here = executor.on(origin());
        let answer: Value = here.op("probe.look", &json!({})).await.unwrap();
        assert_eq!(answer, Value::Null);
        assert_eq!(asked(&routed, HERE).await.unwrap(), Value::Null);
        assert_eq!(asked(&routed, THERE).await.unwrap(), Value::Null);
        assert_eq!(agent.await.unwrap(), [None, None, Some(json!(THERE))]);
    }

    #[tokio::test]
    async fn a_call_that_never_left_says_that_nothing_was_done() {
        let missing = Path::new("/nonexistent/agent.sock");
        let on_this_host = FakeNodes::new();
        on_this_host.local(id(THERE));
        let unreachable = "host.error.unreachable";
        let cases: [(Option<Arc<dyn NodeLinks>>, &str); 5] = [
            (None, unreachable),
            (Some(Arc::new(FakeNodes::new())), unreachable),
            (Some(Arc::new(on_this_host)), unreachable),
            (
                Some(Arc::new(Refusing("host.error.frozen"))),
                "host.error.frozen",
            ),
            (
                Some(Arc::new(Refusing("host.error.busy"))),
                "host.error.busy",
            ),
        ];
        for (links, key) in cases {
            let routed = attached(missing, PATIENCE, links);
            let error = asked(&routed, THERE).await.unwrap_err();
            assert_failed(&error, key, Some("none"));
        }
        let (routed, opened) = wired(PATIENCE, Duration::ZERO, None);
        drop(opened);
        let error = asked(&routed, THERE).await.unwrap_err();
        assert_failed(&error, unreachable, Some("none"));
        let (routed, mut opened) = wired(PATIENCE, Duration::ZERO, None);
        let long = json!({ "text": "x".repeat(MIB) });
        let error = given(&routed, THERE, &long).await.unwrap_err();
        assert_failed(&error, "host.error.args", Some("none"));
        assert!(opened.try_recv().is_err());
    }

    #[tokio::test]
    async fn the_agent_of_this_host_tells_the_outcome_to_a_call_that_named_a_node_alone() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("agent.sock");
        let nodes = FakeNodes::new();
        nodes.local(id(THERE));
        let routed = attached(&socket, PATIENCE, Some(Arc::new(nodes)));
        let executor: &dyn HostExecutor = &routed;
        let unreachable = "host.error.unreachable";
        for outcome in ["none", "unknown"] {
            let error = asked(&routed, THERE).await.unwrap_err();
            assert_failed(&error, unreachable, Some(outcome));
            let plain: Result<Value> = executor.on(origin()).op("probe.look", &json!({})).await;
            let plain = plain.unwrap_err();
            assert_eq!(plain.key(), unreachable);
            assert_eq!(plain.params()["detail"], error.params()["detail"]);
            assert_eq!(plain.params().len(), 1, "{plain}");
            if outcome == "none" {
                let listener = UnixListener::bind(&socket).unwrap();
                tokio::spawn(async move {
                    while let Ok((stream, _)) = listener.accept().await {
                        let mut line = String::new();
                        BufReader::new(stream).read_line(&mut line).await.ok();
                    }
                });
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn one_limit_covers_the_way_to_the_node_the_request_and_the_answer() {
        let (routed, mut opened) = wired(LIMIT, LIMIT * 3 / 5, None);
        let node = async {
            let (mut far, request) = request(&mut opened).await;
            sleep(LIMIT * 3 / 5).await;
            far.write_all(done(&request).as_bytes()).await.ok();
        };
        let error = tokio::select! {
            biased;
            told = asked(&routed, THERE) => told.unwrap_err(),
            () = node => panic!("the node had time to answer"),
        };
        assert_eq!(error.key(), "host.error.timeout");

        let (routed, mut opened) = wired(LIMIT, Duration::ZERO, None);
        let (told, _node) = tokio::join!(asked(&routed, THERE), request(&mut opened));
        assert_failed(&told.unwrap_err(), "host.error.timeout", Some("unknown"));
        assert!(opened.try_recv().is_err(), "the operation was sent again");

        let (routed, _opened) = wired(LIMIT, PATIENCE, None);
        let error = asked(&routed, THERE).await.unwrap_err();
        assert_failed(&error, "host.error.timeout", Some("none"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_operation_is_waited_for_beyond_the_limit_and_the_way_to_its_node_is_not() {
        let hour = Duration::from_secs(60 * 60);
        let (routed, mut opened) = wired(LIMIT, Duration::ZERO, None);
        let executor: &dyn HostExecutor = &routed;
        let host = executor.node(id(THERE)).on(origin());
        let calls = async {
            let packed: Result<Value> = host.long_op("probe.pack", &json!({})).await;
            let copy = json!({ "statement": "dump" });
            let copied: Result<Value> = host.op("mariadb.exec", &copy).await;
            [packed, copied]
        };
        let node = async {
            for _ in 0..2 {
                let (mut far, request) = request(&mut opened).await;
                sleep(hour).await;
                far.write_all(done(&request).as_bytes()).await.unwrap();
            }
        };
        let (answers, ()) = tokio::join!(calls, node);
        for answer in answers {
            assert_eq!(answer.unwrap(), Value::Null);
        }

        let (routed, _opened) = wired(LIMIT, hour, None);
        let executor: &dyn HostExecutor = &routed;
        let host = executor.node(id(THERE)).on(origin());
        let told: Result<Value> = host.long_op("probe.pack", &json!({})).await;
        assert_failed(&told.unwrap_err(), "host.error.timeout", Some("none"));
    }

    #[tokio::test]
    async fn a_refusal_before_the_handler_by_an_agent_of_another_version_is_outdated() {
        for key in [
            "host.error.args",
            "host.error.frame",
            "host.error.unknown_op",
        ] {
            let (same, _) = answered(&refusal(key, "no"), None).await;
            assert_failed(&same.unwrap_err(), key, None);
            let (other, _) = answered(&refusal(key, "no"), Some("0.8.0")).await;
            let other = other.unwrap_err();
            assert_failed(&other, "host.error.outdated", Some("none"));
            assert_eq!(other.params()["op"], "probe.look");
            assert_eq!(other.params()["version"], "0.8.0");
        }
        for version in [None, Some("0.8.0")] {
            let epoch = "vm.machine.error.epoch";
            let (told, _) = answered(&refusal(epoch, "older"), version).await;
            assert_failed(&told.unwrap_err(), epoch, None);
        }
    }

    #[tokio::test]
    async fn an_answer_a_node_may_not_give_is_a_frame_error_and_is_read_no_further_than_its_limit()
    {
        let long = "x".repeat(5 * MIB);
        for answer in [
            refusal("host.error. busy", "no"),
            refusal("Host.error.busy", "no"),
            refusal("", "no"),
            refusal(&"k".repeat(129), "no"),
            "{\"id\":0,\"ok\":true}\n".to_owned(),
            "{\"id\":ID,\"ok\":false}\n".to_owned(),
            "ready\n".to_owned(),
            format!("{{\"id\":ID,\"ok\":true,\"data\":\"{long}\"}}\n"),
        ] {
            let (told, taken) = answered(&answer, None).await;
            assert_failed(&told.unwrap_err(), "host.error.frame", Some("unknown"));
            assert!(taken <= 4 * MIB + SHORT, "{taken} bytes were read");
        }
        let detail = "x".repeat(4 * 1024);
        let (told, _) = answered(&refusal(&"k".repeat(128), &detail), None).await;
        let error = told.unwrap_err();
        assert_failed(&error, &"k".repeat(128), None);
        assert_eq!(error.params()["detail"], detail);
        let (cut, _) = answered("{\"id\":ID,\"ok\":true}", None).await;
        assert_failed(&cut.unwrap_err(), "host.error.unreachable", Some("unknown"));
    }

    #[tokio::test]
    async fn a_long_detail_of_a_node_is_cut_and_its_refusal_stays_what_it_was() {
        for long in ["x".repeat(4 * 1024 + 1), "ж".repeat(MIB)] {
            let (told, _) = answered(&refusal("host.error.exec_failed", &long), None).await;
            let error = told.unwrap_err();
            assert_failed(&error, "host.error.exec_failed", None);
            let detail = error.params()["detail"].as_str().unwrap();
            let kept = detail.strip_suffix('…').expect("a cut detail says so");
            assert!(long.starts_with(kept), "{kept}");
            assert!((4 * 1024 - 1..=4 * 1024).contains(&detail.len()));
        }
        let (told, _) =
            answered(&refusal("host.error.args", &"x".repeat(MIB)), Some("0.8.0")).await;
        assert_failed(&told.unwrap_err(), "host.error.outdated", Some("none"));
    }

    #[tokio::test(start_paused = true)]
    async fn long_answers_of_one_node_are_read_one_at_a_time_and_hold_up_nobody_else() {
        let (routed, mut opened) = wired(PATIENCE, Duration::ZERO, None);
        let routed = Arc::new(routed);
        let ask = |node: &'static str| {
            let routed = Arc::clone(&routed);
            tokio::spawn(async move {
                asked(&routed, node)
                    .await
                    .map(|data| data.to_string().len())
            })
        };
        let answer = |request: &Value, bytes: usize| {
            let data = "x".repeat(bytes);
            format!(
                "{{\"id\":{},\"ok\":true,\"data\":\"{data}\"}}\n",
                request["id"]
            )
        };
        let first = ask(THERE);
        let (mut slow, heard) = request(&mut opened).await;
        let long = answer(&heard, 2 * SHORT);
        let (begin, end) = long.as_bytes().split_at(long.len() - 1);
        slow.write_all(begin).await.unwrap();

        let mut second = ask(THERE);
        let (mut waiting, heard) = request(&mut opened).await;
        let long = answer(&heard, 2 * SHORT);
        let sent = tokio::spawn(async move { waiting.write_all(long.as_bytes()).await });
        for (node, bytes) in [(THERE, 1), (ELSEWHERE, 2 * SHORT)] {
            let quick = ask(node);
            let (mut far, heard) = request(&mut opened).await;
            far.write_all(answer(&heard, bytes).as_bytes())
                .await
                .unwrap();
            assert_eq!(quick.await.unwrap().unwrap(), bytes + 2);
        }
        assert!(timeout(LIMIT / 4, &mut second).await.is_err());
        assert!(!sent.is_finished());

        slow.write_all(end).await.unwrap();
        assert_eq!(first.await.unwrap().unwrap(), 2 * SHORT + 2);
        assert_eq!(second.await.unwrap().unwrap(), 2 * SHORT + 2);
        sent.await.unwrap().unwrap();
        assert_eq!(routed.turns.waiting(), 0);
    }

    #[tokio::test]
    async fn a_stream_of_a_node_loses_no_byte_that_came_with_the_answer_and_carries_a_mebibyte_each_way()
     {
        let (routed, mut opened) = wired(PATIENCE, Duration::ZERO, None);
        let node = tokio::spawn(async move {
            let (mut far, request) = request(&mut opened).await;
            let answer = format!("{{\"id\":{},\"ok\":true,\"data\":7}}\nready", request["id"]);
            far.write_all(answer.as_bytes()).await.unwrap();
            let (mut read, mut write) = split(far);
            copy(&mut read, &mut write).await.unwrap();
            write.shutdown().await.unwrap();
        });
        let executor: &dyn HostExecutor = &routed;
        let host = executor.node(id(THERE)).on(origin());
        let (data, stream): (u64, _) = host.stream("probe.echo", &json!({})).await.unwrap();
        assert_eq!(data, 7);
        let sent: Vec<u8> = (0..MIB).map(|at| (at % 251) as u8).collect();
        let (mut read, mut write) = split(stream);
        let mut heard = Vec::new();
        let talk = async {
            tokio::join!(
                async {
                    write.write_all(&sent).await.unwrap();
                    write.shutdown().await.unwrap();
                },
                read.read_to_end(&mut heard)
            )
        };
        timeout(PATIENCE, talk).await.unwrap().1.unwrap();
        node.await.unwrap();
        assert_eq!(&heard[..5], b"ready");
        assert!(heard[5..] == sent, "{} bytes came back", heard.len());
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_given_up_closes_its_way_to_the_node_and_none_is_half_closed_before_its_answer()
    {
        let (routed, mut opened) = wired(PATIENCE, Duration::ZERO, None);
        let mut call = Box::pin(asked(&routed, THERE));
        let mut far = tokio::select! {
            told = &mut call => panic!("nobody answered: {told:?}"),
            (mut far, _) = request(&mut opened) => {
                let next = timeout(LIMIT / 4, far.read_u8()).await;
                assert!(next.is_err(), "the way was closed before the answer: {next:?}");
                far
            }
        };
        drop(call);
        let end = timeout(PATIENCE, far.read(&mut [0_u8; 1])).await.unwrap();
        assert_eq!(end.unwrap(), 0);
    }
}
