use std::io::{ErrorKind, Read, Write};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use keel_containers_engine::*;
use serde_json::{Value, json};

const IMAGE: &str = "mirror.gcr.io/library/busybox@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028";
const ORDINARY: Timeouts = Timeouts::new(Duration::from_secs(10), Duration::from_secs(60));
const PULL: Duration = Duration::from_secs(180);
const QUIET: Timeouts = Timeouts::new(Duration::from_secs(10), Duration::from_secs(3));
const SCRIPT: &str = "echo out; echo err >&2; printf 'long '; exec sleep 300";
const GRACE: Duration = Duration::from_secs(1);

struct Stand {
    engine: Engine,
    name: String,
    pulled: bool,
}

impl Stand {
    fn connect() -> Self {
        let socket = std::env::var_os("KEEL_TEST_ENGINE_SOCKET").expect("KEEL_TEST_ENGINE_SOCKET");
        let engine = Engine::connect(PathBuf::from(socket), ORDINARY).expect("the engine");
        let nanos = SystemTime::UNIX_EPOCH.elapsed().expect("the time");
        Self {
            engine,
            name: format!("keel-test-{:x}", nanos.as_nanos()),
            pulled: false,
        }
    }

    fn body(&self) -> Value {
        let command = json!(["sh", "-c", SCRIPT]);
        let labels = json!({ "exitCode": "0", "containerExitCode": "0" });
        match self.engine.kind() {
            Kind::Docker => json!({
                "Image": IMAGE,
                "Cmd": command,
                "Labels": labels,
                "Healthcheck": { "Test": ["CMD", "true"], "Interval": 1_000_000_000 },
                "HostConfig": {
                    "NetworkMode": self.name,
                    "Mounts": [{ "Type": "volume", "Source": self.name, "Target": "/data" }],
                },
            }),
            Kind::Podman => json!({
                "image": IMAGE,
                "command": command,
                "labels": labels,
                "netns": { "nsmode": "bridge" },
                "networks": { (self.name.clone()): {} },
                "volumes": [{ "Name": self.name, "Dest": "/data" }],
            }),
        }
    }
}

impl Drop for Stand {
    fn drop(&mut self) {
        let containers = self.engine.containers(ORDINARY);
        for name in [self.name.clone(), format!("{}-renamed", self.name)] {
            containers.stop(&name, Duration::ZERO).ok();
            containers.remove(&name, true).ok();
        }
        self.engine.networks(ORDINARY).remove(&self.name).ok();
        self.engine.volumes(ORDINARY).remove(&self.name).ok();
        if self.pulled {
            self.engine.images(ORDINARY).remove(IMAGE).ok();
        }
    }
}

fn read_until(terminal: &mut Terminal, expected: &str) -> String {
    let started = Instant::now();
    let mut seen = Vec::new();
    let mut bytes = [0; 512];
    while started.elapsed() < Duration::from_secs(20) {
        match terminal.read(&mut bytes) {
            Ok(0) => break,
            Ok(read) => seen.extend_from_slice(&bytes[..read]),
            Err(error) if error.kind() == ErrorKind::TimedOut => {}
            Err(error) => panic!("{error}"),
        }
        if String::from_utf8_lossy(&seen).contains(expected) {
            break;
        }
    }
    String::from_utf8_lossy(&seen).into_owned()
}

fn a_long_line_carries_one_time(engine: &Engine, name: &str, tty: bool) {
    let command = json!([
        "sh",
        "-c",
        "head -c 40000 /dev/zero | tr '\\0' a; echo; echo next"
    ]);
    let body = match engine.kind() {
        Kind::Docker => json!({ "Image": IMAGE, "Cmd": command, "Tty": tty }),
        Kind::Podman => json!({ "image": IMAGE, "command": command, "terminal": tty }),
    };
    let containers = engine.containers(ORDINARY);
    let id = containers.create(name, &body).expect("created").id;
    containers.start(&id).expect("started");
    containers.wait(&id).expect("ended");
    let query = LogQuery {
        timestamps: true,
        ..LogQuery::default()
    };
    let mut logs = containers.logs(&id, &query).expect("the log");
    let mut lines = Vec::new();
    while let Some(line) = logs.next_line().expect("a line") {
        lines.push(line);
    }
    containers.remove(&id, true).expect("removed");
    let next = lines.pop().expect("the last line");
    assert!(next.text.starts_with("20") && next.text.ends_with(" next") && !next.continued);
    let whole: String = lines.iter().map(|line| line.text.as_str()).collect();
    let (time, text) = whole.split_once(' ').expect("the time");
    assert!(time.starts_with("20"));
    assert_eq!(
        (text.len(), text.trim_matches('a')),
        (40000, ""),
        "tty: {tty}"
    );
}

#[test]
#[ignore = "needs KEEL_TEST_ENGINE_SOCKET"]
fn a_container_lives_its_whole_life() {
    let mut stand = Stand::connect();
    let engine = stand.engine.clone();
    let name = stand.name.clone();
    let info = engine.info(ORDINARY).expect("the information");
    println!("{info:?}");
    assert!(info.root_dir.starts_with('/') && info.memory_total > 0);
    let insecure = engine.insecure_registries(ORDINARY);
    assert!(insecure.expect("the registries").is_some());

    let images = engine.images(ORDINARY);
    stand.pulled = matches!(images.inspect(IMAGE), Err(Error::NotFound { .. }));
    let mut steps = 0;
    let ending = images
        .pull(IMAGE, None, PULL, &mut |_| {
            steps += 1;
            ControlFlow::Continue(())
        })
        .expect("the pull");
    assert_eq!(ending, Ending::Finished);
    assert!(steps > 0);
    let image = images.inspect(IMAGE).expect("the image").typed;
    assert_eq!(image.os, "linux");
    assert!(
        images
            .list()
            .expect("the images")
            .iter()
            .any(|listed| listed.id == image.id)
    );
    let missing = IMAGE.replace("5b0da975", "00000000");
    let refused = images.pull(&missing, None, PULL, &mut |_| ControlFlow::Continue(()));
    println!("{refused:?}");
    assert!(matches!(
        refused,
        Err(Error::NotFound { .. } | Error::Refused { .. })
    ));

    let volumes = engine.volumes(ORDINARY);
    let volume = volumes
        .create(&json!({ "Name": name }))
        .expect("the volume");
    assert_eq!(
        (volume.name.as_str(), volume.driver.as_str()),
        (name.as_str(), "local")
    );
    assert!(
        volumes
            .inspect(&name)
            .expect("the volume")
            .typed
            .options
            .is_empty()
    );
    assert!(
        volumes
            .list()
            .expect("the volumes")
            .iter()
            .any(|v| v.name == name)
    );
    let networks = engine.networks(ORDINARY);
    let network = networks
        .create(&json!({ "Name": name, "Driver": "bridge" }))
        .expect("the network");
    let listed = networks.list().expect("the networks");
    let by_default = match engine.kind() {
        Kind::Docker => ("bridge", Some("docker0")),
        Kind::Podman => ("podman", Some("podman0")),
    };
    assert!(
        listed
            .iter()
            .any(|n| (n.name.as_str(), n.interface.as_deref()) == by_default)
    );
    let mine = listed
        .iter()
        .find(|n| n.id == network.id)
        .expect("the network is listed");
    assert_eq!(mine.name, name);
    assert_eq!(mine.interface.is_some(), engine.kind() == Kind::Podman);
    let described = networks.inspect(&name).expect("the network").typed;
    assert_eq!(
        (&described.id, &described.interface),
        (&mine.id, &mine.interface)
    );

    for tty in [false, true] {
        a_long_line_carries_one_time(&engine, &name, tty);
    }

    let since = SystemTime::now();
    let containers = engine.containers(ORDINARY);
    let created = containers.create(&name, &stand.body()).expect("created");
    let id = created.id.as_str();
    assert!(matches!(
        containers.create(&name, &stand.body()),
        Err(Error::Conflict { .. } | Error::Refused { .. })
    ));
    match engine.kind() {
        Kind::Docker => assert!(matches!(containers.init(id), Err(Error::Unsupported(_)))),
        Kind::Podman => {
            assert_eq!(containers.init(id), Ok(Change::Done));
            assert_eq!(containers.init(id), Ok(Change::Already));
            let prepared = containers.inspect(id).expect("the container");
            assert!(!prepared.typed.state.running);
            let config = prepared.raw["OCIConfigPath"].as_str();
            assert!(config.is_some_and(|path| path.ends_with("/config.json")));
        }
    }
    assert_eq!(containers.start(id), Ok(Change::Done));
    assert_eq!(containers.start(id), Ok(Change::Already));
    let inspect = containers.inspect(id).expect("the container");
    assert_eq!(
        (inspect.typed.id.as_str(), inspect.typed.name.as_str()),
        (id, name.as_str())
    );
    assert!(inspect.typed.state.running && !inspect.typed.config.tty);
    assert_eq!(inspect.typed.image_id, image.id);
    let checked = engine.kind() == Kind::Docker;
    assert_eq!(inspect.typed.state.health.is_some(), checked);
    let listed = containers.list(false).expect("the containers");
    let listed = listed
        .iter()
        .find(|listed| listed.id == id)
        .expect("listed");
    assert_eq!(listed.names, [name.as_str()]);
    assert_eq!(listed.image_id, image.id);
    assert!(listed.networks.contains_key(&name));
    assert_eq!(listed.mounts[0].destination, "/data");
    assert!(
        networks
            .inspect(&name)
            .expect("the network")
            .typed
            .containers
            .contains_key(id)
    );
    networks.disconnect(&name, id).expect("disconnected");
    networks.connect(&name, id, &["alias"]).expect("connected");

    let query = LogQuery {
        follow: true,
        timestamps: true,
        ..LogQuery::default()
    };
    let mut logs = engine.containers(QUIET).logs(id, &query).expect("the log");
    let mut seen = Vec::new();
    let end = loop {
        match logs.next_line() {
            Ok(Some(line)) => seen.push(line),
            end => break end,
        }
    };
    assert_eq!(end, Err(Error::Timeout { sent: true }));
    for (stream, text) in [(LogStream::Stdout, " out"), (LogStream::Stderr, " err")] {
        let found = seen
            .iter()
            .any(|line| line.stream == stream && line.text.ends_with(text));
        assert!(found, "{seen:?}");
    }

    let exec = engine.exec(QUIET);
    let size = TerminalSize {
        columns: 101,
        rows: 33,
    };
    let session = exec.create(id, "/bin/sh", size).expect("the session");
    let mut terminal = exec.start(&session, size).expect("the terminal");
    terminal.write_all(b"stty size\n").expect("typed");
    let screen = read_until(&mut terminal, "33 101");
    assert!(screen.contains("33 101"), "{screen}");
    exec.resize(
        &session,
        TerminalSize {
            columns: 90,
            rows: 20,
        },
    )
    .expect("resized");
    terminal.write_all(b"\x10").expect("typed");
    terminal.write_all(b"\x11").expect("typed");
    terminal.write_all(b"\x15stty size\n").expect("typed");
    let screen = read_until(&mut terminal, "20 90");
    assert!(screen.contains("20 90"), "{screen}");
    let state = exec.inspect(&session).expect("the session");
    assert_eq!((state.running, state.exit_code), (true, None));
    assert!(state.pid.is_some());
    terminal.write_all(b"exit 7\n").expect("typed");
    let mut rest = Vec::new();
    terminal.read_to_end(&mut rest).expect("the end");
    let started = Instant::now();
    while exec.inspect(&session).expect("the session").running && started.elapsed() < GRACE * 5 {
        std::thread::sleep(Duration::from_millis(100));
    }
    let state = exec.inspect(&session).expect("the session");
    assert_eq!((state.exit_code, state.pid), (Some(7), None));

    let abandoned = exec.create(id, "/bin/sh", size).expect("the session");
    let mut terminal = exec.start(&abandoned, size).expect("the terminal");
    read_until(&mut terminal, "#");
    drop(terminal);
    std::thread::sleep(GRACE * 3);
    let left = exec.inspect(&abandoned).expect("the session");
    println!("left by a closed terminal: {left:?}");

    let stats = containers.stats_once(id).expect("the usage");
    println!("{stats:?}");
    assert!(stats.cpu_total > 0 && stats.cpu_system > 0 && stats.memory_limit > 0);
    containers.restart(id, GRACE).expect("restarted");
    assert_eq!(containers.stop(id, GRACE), Ok(Change::Done));
    assert_eq!(containers.stop(id, GRACE), Ok(Change::Already));
    assert_eq!(
        containers.wait(id),
        Ok(Exit {
            code: 137,
            error: None
        })
    );
    containers
        .rename(id, &format!("{name}-renamed"))
        .expect("renamed");
    let usage = images.usage().expect("the usage");
    assert!(usage.containers.iter().any(|used| used.id == id));
    assert!(volumes.remove(&name).is_err());
    containers.remove(id, false).expect("removed");
    assert!(matches!(
        containers.inspect(id),
        Err(Error::NotFound { .. })
    ));

    let mut events = Vec::new();
    let mut healthy = false;
    let end = engine.events(QUIET, Some(since), &mut |event| {
        match event {
            EngineEvent::Container(event) if event.id == id => match event.action {
                ContainerAction::HealthStatus(state) => healthy |= state == HealthState::Healthy,
                _ => events.push(event),
            },
            _ => {}
        }
        ControlFlow::Continue(())
    });
    assert_eq!(end, Err(Error::Timeout { sent: true }));
    assert_eq!(healthy, checked);
    println!("{events:?}");
    let actions: Vec<_> = events.iter().map(|event| event.action).collect();
    assert_eq!(
        actions,
        [
            ContainerAction::Start,
            ContainerAction::Die,
            ContainerAction::Start,
            ContainerAction::Die,
            ContainerAction::Rename,
            ContainerAction::Destroy,
        ]
    );
    let exit_code = match engine.kind() {
        Kind::Docker => None,
        Kind::Podman => Some(137),
    };
    assert_eq!(events[3].exit_code, exit_code);

    networks
        .remove(&network.id)
        .expect("the network is removed");
    volumes.remove(&name).expect("the volume is removed");
    if stand.pulled {
        images.remove(IMAGE).expect("the image is removed");
        stand.pulled = false;
        assert!(matches!(images.inspect(IMAGE), Err(Error::NotFound { .. })));
    }
}
