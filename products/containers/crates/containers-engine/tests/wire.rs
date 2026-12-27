mod common;

use std::io::{ErrorKind, Read, Write};
use std::ops::ControlFlow;
use std::os::unix::net::UnixListener;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::*;
use keel_containers_engine::*;
use serde_json::json;

const SHORT: Timeouts = Timeouts::new(Duration::from_secs(5), Duration::from_millis(500));
const MINUTE: Duration = Duration::from_secs(60);
const SIZE: TerminalSize = TerminalSize {
    columns: 120,
    rows: 40,
};

fn go_on<T>(_: T) -> ControlFlow<()> {
    ControlFlow::Continue(())
}

fn frame(stream: u8, bytes: &[u8]) -> Vec<u8> {
    let mut frame = vec![stream, 0, 0, 0];
    frame.extend((bytes.len() as u32).to_be_bytes());
    frame.extend(bytes);
    frame
}

fn line(stream: LogStream, text: &str) -> LogLine {
    LogLine {
        stream,
        text: text.to_owned(),
        cut: false,
        continued: false,
    }
}

fn lines(logs: &mut Logs) -> Result<Vec<LogLine>, Error> {
    std::iter::from_fn(|| logs.next_line().transpose()).collect()
}

#[test]
fn an_engine_is_recognised_and_an_old_one_is_refused() {
    let (_fake, engine) = Fake::docker(vec![]);
    assert_eq!(
        (engine.kind(), engine.api().to_string()),
        (Kind::Docker, "1.51".to_owned())
    );
    let (_fake, engine) = Fake::podman(vec![]);
    assert_eq!(
        (engine.kind(), engine.api().to_string()),
        (Kind::Podman, "1.41".to_owned())
    );
    for (name, said, api, expected) in [
        ("Engine", "19.03.15", "1.40", Some("19.03.15")),
        ("Podman Engine", "4.9.3", "1.41", Some("4.9.3")),
        ("Something", "1.0", "1.50", None),
    ] {
        let fake = Fake::new(vec![
            sized("200 OK", &json!("OK")),
            version(name, said, api),
        ]);
        match (Engine::connect(&fake.socket, QUICK), expected) {
            (Err(Error::TooOld { version }), Some(expected)) => assert_eq!(version, expected),
            (Err(Error::Broken { .. }), None) => {}
            (other, _) => panic!("{name} {said}: {other:?}"),
        }
    }
}

#[test]
fn a_missing_and_an_abandoned_socket_mean_the_engine_is_not_running() {
    let directory = tempfile::tempdir().expect("a directory");
    let socket = directory.path().join("engine.sock");
    assert_eq!(
        Engine::connect(&socket, QUICK).err(),
        Some(Error::NotRunning)
    );
    drop(UnixListener::bind(&socket).expect("a socket"));
    assert_eq!(
        Engine::connect(&socket, QUICK).err(),
        Some(Error::NotRunning)
    );
}

#[test]
fn a_chunked_answer_with_a_strange_header_is_read_whole() {
    let mut pieces =
        vec![b"HTTP/1.1 200 OK\r\nX-Strange: \xff\r\ntransfer-encoding: Chunked\r\n\r\n".to_vec()];
    pieces.extend(b"5;note=1\r\n[{\"Id\r\n".chunks(1).map(<[u8]>::to_vec));
    pieces.push(chunk(
        b"\":\"a\",\"Created\":1,\"Size\":-1,\"RepoTags\":null}]",
    ));
    pieces.push(b"0\r\n\r\n".to_vec());
    let (fake, engine) = Fake::docker(vec![Reply::Pieces(pieces)]);
    let images = engine.images(QUICK).list().expect("the images");
    assert_eq!((images[0].id.as_str(), images[0].size), ("a", -1));
    let request = fake.request();
    assert!(request.starts_with("GET /v1.51/images/json HTTP/1.1\r\n"));
    assert!(request.contains("\r\nConnection: close\r\n"));
}

#[test]
fn an_answer_that_is_cut_or_ambiguous_is_broken() {
    for head in [
        "",
        "HTTP/1.1 200 OK\r\nContent-",
        "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n[]",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n[]\r\n",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n[] \r\n0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n+2\r\n[]\r\n0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n[]",
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n[]",
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n[]",
        "HTTP/1.1 200 OK\r\nContent-Length: +2\r\n\r\n[]",
        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}",
        "HTTP/1.1 101 UPGRADED\r\n\r\n[]",
        "not http\r\n\r\n",
        &format!("HTTP/1.1 200 OK\r\n{}\r\n[]", "X: y\r\n".repeat(101)),
    ] {
        let (_fake, engine) = Fake::docker(vec![raw(head)]);
        let error = engine.images(QUICK).list().expect_err(head);
        assert!(
            matches!(error, Error::Broken { sent: true, .. }),
            "{head:?}: {error:?}"
        );
        assert!(error.outcome_unknown());
    }
}

#[test]
fn an_answer_over_the_limit_is_an_error_and_not_a_cut() {
    const MEBIBYTE: usize = 1024 * 1024;
    let piece = vec![b' '; MEBIBYTE];
    let pieces: Vec<&[u8]> = vec![&piece; 17];
    let long_head = format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "y".repeat(70 * 1024));
    let (_fake, engine) = Fake::docker(vec![
        raw("HTTP/1.1 200 OK\r\nContent-Length: 99999999999\r\n\r\n"),
        chunked(&pieces[..5], true),
        chunked(&pieces, true),
        raw(long_head),
    ]);
    let volumes = engine.volumes(QUICK);
    assert_eq!(
        volumes.list().err(),
        Some(Error::TooLarge {
            limit: 16 * MEBIBYTE
        })
    );
    assert_eq!(
        volumes.inspect("data").err(),
        Some(Error::TooLarge {
            limit: 4 * MEBIBYTE
        })
    );
    assert_eq!(
        volumes.list().err(),
        Some(Error::TooLarge {
            limit: 16 * MEBIBYTE
        })
    );
    assert_eq!(
        volumes.list().err(),
        Some(Error::TooLarge { limit: 64 * 1024 })
    );
}

#[test]
fn a_dripping_answer_does_not_outlive_the_time_for_the_whole_answer() {
    let mut pieces = vec![b"HTTP/1.1 200 OK\r\n\r\n".to_vec()];
    pieces.extend(std::iter::repeat_n(b" ".to_vec(), 5000));
    let (_fake, engine) = Fake::docker(vec![Reply::Pieces(pieces)]);
    let started = Instant::now();
    assert_eq!(
        engine.images(SHORT).list().err(),
        Some(Error::Timeout { sent: true })
    );
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_status_becomes_its_error_and_a_repeated_start_is_no_error() {
    let (fake, engine) = Fake::docker(vec![
        sized("404 Not Found", &json!({ "message": "No such container" })),
        sized("409 Conflict", &json!({ "message": "name in use" })),
        raw("HTTP/1.1 403 Forbidden\r\n\r\nno"),
        raw("HTTP/1.1 500 Internal Server Error\r\nContent-Length: 900\r\n\r\nhalf"),
        raw("HTTP/1.1 304 Not Modified\r\n\r\n"),
        raw("HTTP/1.1 204 No Content\r\n\r\n"),
        raw("HTTP/1.1 204 No Content\r\n\r\n"),
    ]);
    let containers = engine.containers(QUICK);
    let said = |text: &str| text.to_owned();
    assert_eq!(
        containers.start(ID),
        Err(Error::NotFound {
            message: said("No such container")
        })
    );
    assert_eq!(
        containers.rename(ID, "web"),
        Err(Error::Conflict {
            message: said("name in use")
        })
    );
    assert_eq!(
        containers.start(ID),
        Err(Error::Denied {
            message: said("no")
        })
    );
    assert_eq!(
        containers.start(ID),
        Err(Error::Refused {
            status: 500,
            message: said("half")
        })
    );
    assert_eq!(containers.start(ID), Ok(Change::Already));
    assert_eq!(
        containers.stop(ID, Duration::from_millis(1500)),
        Ok(Change::Done)
    );
    assert_eq!(containers.unpause(ID), Ok(()));
    for _ in 0..5 {
        fake.request();
    }
    let stop = fake.request();
    assert!(stop.starts_with(&format!(
        "POST /v1.51/containers/{ID}/stop?t=2 HTTP/1.1\r\n"
    )));
    assert!(stop.ends_with("Content-Length: 0\r\n\r\n"));
    let unpause = format!("POST /v1.51/containers/{ID}/unpause HTTP/1.1\r\n");
    assert!(fake.request().starts_with(&unpause));
}

#[test]
fn a_hostile_value_never_reaches_the_socket() {
    let (_fake, engine) = Fake::docker(vec![]);
    let containers = engine.containers(QUICK);
    for id in ["", "..", "x/../../images/prune", "x\r\nHost: y"] {
        assert!(
            matches!(containers.start(id), Err(Error::Invalid(_))),
            "{id:?}"
        );
    }
    assert!(matches!(
        engine
            .images(QUICK)
            .pull("docker.io/library/nginx", None, MINUTE, &mut go_on),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn a_container_is_created_through_the_interface_of_its_engine() {
    let created = || sized("201 Created", &json!({ "Id": ID, "Warnings": null }));
    let body = json!({ "image": "nginx" });
    let (fake, engine) = Fake::docker(vec![created()]);
    engine
        .containers(QUICK)
        .create("web", &body)
        .expect("a container");
    let request = fake.request();
    assert!(request.starts_with("POST /v1.51/containers/create?name=web HTTP/1.1\r\n"));
    assert!(request.ends_with("\r\n\r\n{\"image\":\"nginx\"}"));

    let (fake, engine) = Fake::podman(vec![created()]);
    let containers = engine.containers(QUICK);
    containers.create("web", &body).expect("a container");
    let request = fake.request();
    assert!(request.starts_with("POST /v5.0.0/libpod/containers/create HTTP/1.1\r\n"));
    assert!(request.ends_with("{\"image\":\"nginx\",\"name\":\"web\"}"));
    let other = json!({ "name": "other" });
    assert!(matches!(
        containers.create("web", &other),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn a_container_is_prepared_only_by_podman() {
    let (fake, engine) = Fake::podman(vec![
        raw("HTTP/1.1 204 No Content\r\n\r\n"),
        raw("HTTP/1.1 304 Not Modified\r\n\r\n"),
        sized(
            "404 Not Found",
            &json!({ "cause": "no such container", "message": "no container", "response": 404 }),
        ),
    ]);
    let containers = engine.containers(QUICK);
    assert_eq!(containers.init(ID), Ok(Change::Done));
    assert!(fake.request().starts_with(&format!(
        "POST /v5.0.0/libpod/containers/{ID}/init HTTP/1.1\r\n"
    )));
    assert_eq!(containers.init(ID), Ok(Change::Already));
    assert!(matches!(containers.init(ID), Err(Error::NotFound { .. })));
    assert!(matches!(containers.init("../x"), Err(Error::Invalid(_))));

    let (_fake, engine) = Fake::docker(vec![]);
    let refused = engine.containers(QUICK).init(ID);
    assert!(matches!(refused, Err(Error::Unsupported(_))));
}

#[test]
fn a_network_of_podman_has_its_real_name_and_interface() {
    let answer = |text: &str| sized("200 OK", &serde_json::from_str(text).expect("JSON"));
    let (fake, engine) = Fake::podman(vec![
        answer(include_str!("answers/podman-5.4.2/networks.json")),
        answer(include_str!("answers/podman-5.4.2/network.json")),
    ]);
    let networks = engine.networks(QUICK);
    let listed = networks.list().expect("the networks");
    let named: Vec<_> = listed
        .iter()
        .map(|network| (network.name.as_str(), network.interface.as_deref()))
        .collect();
    assert_eq!(
        named,
        [
            ("keel-test-a", Some("podman1")),
            ("keel-test-m", None),
            ("podman", Some("podman0")),
        ]
    );
    let nameless = listed.iter().map(|network| network.without_names);
    assert_eq!(nameless.collect::<Vec<_>>(), [false, true, true]);
    assert!(
        fake.request()
            .starts_with("GET /v5.0.0/libpod/networks/json HTTP/1.1\r\n")
    );

    let inspect = networks.inspect("keel-test-a").expect("the network");
    assert!(
        fake.request()
            .starts_with("GET /v5.0.0/libpod/networks/keel-test-a/json HTTP/1.1\r\n")
    );
    let network = inspect.typed;
    assert_eq!(network.id, listed[0].id);
    assert_eq!(network.interface.as_deref(), Some("podman1"));
    assert_eq!(network.labels["keel"], "1");
    let members: Vec<_> = network.containers.values().collect();
    assert_eq!(members[0].name, "keel-test-c");
    assert_eq!(members[0].ipv4_address, "10.89.0.2/24");
    assert!(matches!(networks.inspect("../x"), Err(Error::Invalid(_))));
}

#[test]
fn a_network_of_docker_has_an_interface_only_when_the_engine_names_it() {
    let recorded = include_str!("answers/docker-26.1.4/networks.json");
    let mut said: serde_json::Value = serde_json::from_str(recorded).expect("JSON");
    let list = |said: &serde_json::Value| {
        let (_fake, engine) = Fake::docker(vec![sized("200 OK", said)]);
        let listed = engine.networks(QUICK).list().expect("the networks");
        listed
            .into_iter()
            .map(|network| (network.name, network.interface))
            .collect::<Vec<_>>()
    };
    let named =
        |name: &str, interface: Option<&str>| (name.to_owned(), interface.map(str::to_owned));
    assert_eq!(
        list(&said),
        [
            named("keel-test-b", Some("keelb0")),
            named("none", None),
            named("host", None),
            named("bridge", Some("docker0")),
            named("keel-test-a", None),
        ]
    );
    for hostile in ["", "..", "../../etc", "a b", "a\n", "sixteen-letters-"] {
        said[0]["Options"]["com.docker.network.bridge.name"] = hostile.into();
        assert_eq!(list(&said)[0], named("keel-test-b", None), "{hostile:?}");
    }
}

#[test]
fn unknown_insecure_registries_are_told_from_none() {
    type Edit = fn(&mut serde_json::Value);
    let docker = |edit: Edit| {
        let recorded = include_str!("answers/docker-26.1.4/registries.json");
        let mut said = json!({});
        said["RegistryConfig"] = serde_json::from_str(recorded).expect("JSON");
        edit(&mut said["RegistryConfig"]);
        let (_fake, engine) = Fake::docker(vec![sized("200 OK", &said)]);
        engine.insecure_registries(QUICK).expect("the registries")
    };
    let podman = |edit: Edit| {
        let recorded = include_str!("answers/podman-5.4.2/registries.json");
        let mut said = json!({});
        said["registries"] = serde_json::from_str(recorded).expect("JSON");
        edit(&mut said["registries"]);
        let (_fake, engine) = Fake::podman(vec![sized("200 OK", &said)]);
        engine.insecure_registries(QUICK).expect("the registries")
    };
    let told = |list: &[&str]| Some(list.iter().map(|&name| name.to_owned()).collect::<Vec<_>>());

    assert_eq!(
        docker(|_| {}),
        told(&["registry.test:5000", "10.20.0.0/16", "127.0.0.0/8"])
    );
    let unknown: [Edit; 5] = [
        |said| *said = json!(null),
        |said| drop(said.as_object_mut().expect("an object").remove("Mirrors")),
        |said| said["IndexConfigs"] = json!(null),
        |said| said["InsecureRegistryCIDRs"] = json!(null),
        |said| said["IndexConfigs"]["docker.io"] = json!({}),
    ];
    for edit in unknown {
        assert_eq!(docker(edit), None);
    }

    assert_eq!(
        podman(|_| {}),
        told(&["mirrored.test", "registry.test:5000"])
    );
    let only_search: Edit = |said| *said = json!({ "search": ["docker.io"] });
    assert_eq!(podman(only_search), told(&[]));
    let unknown: [Edit; 3] = [
        |said| *said = json!(null),
        |said| said["safe.test"] = json!({}),
        |said| said["mirrored.test"]["Mirrors"] = json!([{}]),
    ];
    for edit in unknown {
        assert_eq!(podman(edit), None);
    }
}

#[test]
fn a_mirror_without_a_verified_certificate_makes_docker_hub_insecure() {
    let recorded = include_str!("answers/docker-26.1.4/registries.json");
    let hub_is_insecure = |mirrors: &[&str], range: &str| {
        let mut registries: serde_json::Value = serde_json::from_str(recorded).expect("JSON");
        registries["Mirrors"] = json!(mirrors);
        registries["InsecureRegistryCIDRs"] = json!([range, "::1/128", "127.0.0.0/8"]);
        let said = json!({ "RegistryConfig": registries });
        let (_fake, engine) = Fake::docker(vec![sized("200 OK", &said)]);
        let insecure = engine.insecure_registries(QUICK).expect("the registries");
        let insecure = insecure.expect("a known list");
        insecure.iter().any(|name| name == "docker.io")
    };
    let loopback = "127.0.0.0/8";
    let secure = [
        "https://mirror.test/",
        "HTTPS://mirror.test:5000/hub/",
        "https://[fd00::1]:5000/",
        "https://registry.test/",
    ];
    assert!(!hub_is_insecure(&secure, loopback));
    for mirror in [
        "http://mirror.test/",
        "HTTP://mirror.test/",
        "mirror.test:5000",
        "https://",
        "https://mirror.test:port/",
        "https://mirror test/",
        "",
        "https://registry.test:5000/",
        "https://127.0.0.1:5000/",
    ] {
        assert!(
            hub_is_insecure(&[secure[0], mirror], loopback),
            "{mirror:?}"
        );
    }
    for (mirror, range, insecure) in [
        ("https://10.20.255.1:5000/", "10.20.0.0/16", true),
        ("https://10.21.0.1:5000/", "10.20.0.0/16", false),
        ("https://[fd00::1]/", "fd00::/8", true),
        ("https://[fd00::1]/", "10.20.0.0/16", false),
        ("https://mirror.test/", "10.20.0.0/16", true),
        ("https://10.21.0.1/", "10.20.0.0", true),
    ] {
        assert_eq!(
            hub_is_insecure(&[mirror], range),
            insecure,
            "{mirror} {range}"
        );
    }
}

#[test]
fn an_inspected_container_keeps_the_whole_answer_out_of_its_debug_form() {
    let (_fake, engine) = Fake::docker(vec![container(false)]);
    let inspect = engine.containers(QUICK).inspect(ID).expect("a container");
    assert_eq!(inspect.typed.name, "web");
    assert_eq!(inspect.raw["Config"]["Env"][0], "TOKEN=hunter2");
    assert!(!format!("{inspect:?}").contains("hunter2"));
}

#[test]
fn the_inspected_containers_of_real_engines_are_understood() {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let mut seen = 0;
    for engine in std::fs::read_dir(fixtures).expect("the fixtures") {
        for file in std::fs::read_dir(engine.expect("an engine").path()).expect("the files") {
            let file = file.expect("a file").path();
            let text = std::fs::read_to_string(&file).expect("a fixture");
            let raw = serde_json::from_str(&text).expect("a fixture in JSON");
            let (_fake, engine) = Fake::docker(vec![sized("200 OK", &raw)]);
            let inspect = engine.containers(QUICK).inspect(ID).expect("a container");
            let case = file.file_name().expect("a name").to_string_lossy();
            let case = case.split('.').next().expect("a case");
            assert_eq!(inspect.typed.name, format!("keel-test-{case}"));
            assert!(inspect.typed.state.running);
            assert!(inspect.typed.state.health.is_none());
            assert!(inspect.typed.image_id.starts_with("sha256:"));
            assert_eq!(inspect.typed.image_id.len(), 71);
            assert_eq!(inspect.raw, raw);
            seen += 1;
        }
    }
    assert_eq!(seen, 20);
}

#[test]
fn health_is_told_only_of_a_container_that_is_checked() {
    let inspect = |test: serde_json::Value| {
        let checked = json!({
            "Id": ID, "Name": "web", "Image": "00", "Created": "",
            "State": {
                "Status": "running", "Running": true, "Pid": 7, "ExitCode": 0,
                "Error": "a\u{1b}[31m", "StartedAt": "", "FinishedAt": "",
                "Health": { "Status": "starting" },
            },
            "Config": { "Image": "nginx", "Healthcheck": { "Test": test } },
        });
        let (_fake, engine) = Fake::podman(vec![sized("200 OK", &checked)]);
        let inspect = engine.containers(QUICK).inspect(ID).expect("a container");
        assert_eq!(inspect.typed.state.error, "a [31m");
        inspect.typed.state.health.map(|health| health.status)
    };
    assert_eq!(inspect(json!(["CMD", "true"])).as_deref(), Some("starting"));
    assert_eq!(inspect(json!(["NONE"])), None);
    assert_eq!(inspect(json!(null)), None);
}

#[test]
fn a_terminal_of_an_old_interface_is_resized_after_the_start() {
    let fake = Fake::new(vec![
        sized("200 OK", &json!("OK")),
        version("Engine", "20.10.24", "1.41"),
        raw("HTTP/1.1 101 UPGRADED\r\n\r\n$ "),
        raw("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"),
        sized(
            "200 OK",
            &json!({ "Running": true, "ExitCode": null, "ContainerID": ID, "Pid": -1 }),
        ),
    ]);
    let engine = Engine::connect(&fake.socket, QUICK).expect("an engine");
    let exec = engine.exec(QUICK);
    exec.start("session", SIZE).expect("a terminal");
    for _ in 0..3 {
        fake.request();
    }
    assert!(
        fake.request()
            .starts_with("POST /v1.41/exec/session/resize?h=40&w=120 ")
    );
    assert_eq!(exec.inspect("session").expect("the session").pid, None);
}

#[test]
fn a_failed_resize_does_not_hide_what_the_terminal_says() {
    let fake = Fake::new(vec![
        sized("200 OK", &json!("OK")),
        version("Engine", "20.10.24", "1.41"),
        raw("HTTP/1.1 101 UPGRADED\r\n\r\nno such shell"),
        raw("HTTP/1.1 500 Internal Server Error\r\n\r\nnot started"),
    ]);
    let engine = Engine::connect(&fake.socket, QUICK).expect("an engine");
    let mut terminal = engine
        .exec(QUICK)
        .start("session", SIZE)
        .expect("a terminal");
    let mut said = String::new();
    terminal.read_to_string(&mut said).expect("the reason");
    assert_eq!(said, "no such shell");
}

#[test]
fn a_terminal_carries_bytes_both_ways_after_the_upgrade() {
    for head in [
        "HTTP/1.1 101 UPGRADED\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n\r\n$ ",
        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.docker.raw-stream\r\n\r\n$ ",
    ] {
        let (fake, engine) = Fake::docker(vec![Reply::Echo(head.into())]);
        let mut terminal = engine
            .exec(SHORT)
            .start("session", SIZE)
            .expect("a terminal");
        let request = fake.request();
        assert!(request.contains("\r\nConnection: Upgrade\r\nUpgrade: tcp\r\n"));
        assert!(request.contains("\"ConsoleSize\":[40,120]"));
        let mut prompt = [0; 2];
        terminal.read_exact(&mut prompt).expect("the prompt");
        assert_eq!(&prompt, b"$ ");
        let silence = terminal.read(&mut prompt).expect_err("nothing was typed");
        assert_eq!(silence.kind(), ErrorKind::TimedOut);
        terminal.write_all(b"ls\x1b[A").expect("typed");
        let mut echoed = [0; 5];
        terminal.read_exact(&mut echoed).expect("the echo");
        assert_eq!(&echoed, b"ls\x1b[A");
    }
    let (_fake, engine) = Fake::docker(vec![chunked(&[b"$ "], true)]);
    let refused = engine.exec(QUICK).start("session", SIZE).err();
    assert!(matches!(refused, Some(Error::Broken { .. })));
}

#[test]
fn a_terminal_that_is_handed_over_loses_nothing_that_came_with_the_head() {
    let head = "HTTP/1.1 101 UPGRADED\r\n\r\n$ ";
    let (_fake, engine) = Fake::docker(vec![Reply::Echo(head.into())]);
    let terminal = engine.exec(QUICK).start("session", SIZE);
    let (said, mut stream) = terminal.expect("a terminal").into_parts();
    assert_eq!(said, b"$ ");
    stream.write_all(b"ls").expect("typed");
    let mut echoed = [0; 2];
    stream.read_exact(&mut echoed).expect("the echo");
    assert_eq!(&echoed, b"ls");
}

#[test]
fn log_frames_are_put_together_however_they_are_cut() {
    let mut all = frame(1, b"one\ntw");
    all.extend(frame(2, b"bad\xff\x1b[0m\n"));
    all.extend(frame(1, b""));
    all.extend(frame(1, b"o\nlast"));
    for size in [1, 3, 7, all.len()] {
        let pieces: Vec<&[u8]> = all.chunks(size).collect();
        let (fake, engine) = Fake::docker(vec![container(false), chunked(&pieces, true)]);
        let query = LogQuery {
            since: Some(UNIX_EPOCH + Duration::from_millis(1500)),
            tail: Some(100),
            ..LogQuery::default()
        };
        let mut logs = engine.containers(QUICK).logs(ID, &query).expect("the log");
        assert_eq!(
            lines(&mut logs).expect("the lines"),
            [
                line(LogStream::Stdout, "one"),
                line(LogStream::Stderr, "bad\u{fffd}\u{1b}[0m"),
                line(LogStream::Stdout, "two"),
                LogLine {
                    cut: true,
                    ..line(LogStream::Stdout, "last")
                },
            ]
        );
        fake.request();
        assert!(fake.request().contains(
            "/logs?stdout=true&stderr=true&follow=false&timestamps=false&since=1.500000000&tail=100 "
        ));
    }
}

#[test]
fn a_log_that_is_cut_oversized_or_unknown_is_an_error() {
    let open = |stream: &[u8], finished: bool| {
        let (_fake, engine) = Fake::docker(vec![container(false), chunked(&[stream], finished)]);
        let mut logs = engine
            .containers(QUICK)
            .logs(ID, &LogQuery::default())
            .expect("the log");
        let error = lines(&mut logs).expect_err("a broken log");
        assert_eq!(logs.next_line(), Err(error.clone()));
        error
    };
    assert_eq!(open(&frame(1, b"half"), false), cut_short());
    assert!(matches!(
        open(&frame(1, b"half")[..10], true),
        Error::Broken { .. }
    ));
    assert_eq!(
        open(&[1, 0, 0, 0, 0, 0x10, 0, 1], true),
        Error::TooLarge { limit: 1024 * 1024 }
    );
    assert!(matches!(
        open(b"plain text of a terminal", true),
        Error::Broken { .. }
    ));
    assert!(matches!(
        open(&frame(3, b"no driver"), true),
        Error::Refused { message, .. } if message == "no driver"
    ));
}

#[test]
fn a_log_of_a_terminal_has_no_frames_and_a_long_line_comes_in_pieces() {
    let long = "я".repeat(10 * 1024);
    let (_fake, engine) = Fake::docker(vec![
        container(true),
        raw(format!("HTTP/1.1 200 OK\r\n\r\nx{long}\r\nnext\r\n")),
    ]);
    let mut logs = engine
        .containers(QUICK)
        .logs(ID, &LogQuery::default())
        .expect("the log");
    let lines = lines(&mut logs).expect("the lines");
    let marks: Vec<_> = lines
        .iter()
        .map(|line| (line.cut, line.continued))
        .collect();
    assert_eq!(marks, [(true, false), (false, true), (false, false)]);
    assert_eq!(lines[0].text, format!("x{}", "я".repeat(8191)));
    assert_eq!(
        format!("{}{}", lines[0].text, lines[1].text),
        format!("x{long}")
    );
    assert_eq!(lines[2], line(LogStream::Stdout, "next"));
}

#[test]
fn the_time_is_only_at_the_start_of_a_line_that_comes_in_records() {
    const FIRST: &str = "2026-12-25T18:25:05.116066785Z ";
    const LATER: &str = "2026-12-25T19:25:06.12+01:00 ";
    let part = |letter: &str| letter.repeat(16 * 1024);
    let own = "2020-01-01T00:00:00Z own";
    let framed = [
        frame(1, format!("{FIRST}{}", part("a")).as_bytes()),
        frame(2, format!("{FIRST}err\n").as_bytes()),
        frame(1, format!("{LATER}{}", part("b")).as_bytes()),
        frame(1, format!("{LATER}{own}\n").as_bytes()),
        frame(1, format!("{LATER}\n").as_bytes()),
    ]
    .concat();
    let unframed = format!(
        "{FIRST}{}{LATER}{}{LATER}{own}\r\n{LATER}\r\n",
        part("a"),
        part("b")
    );
    let head = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
    let query = LogQuery {
        timestamps: true,
        ..LogQuery::default()
    };
    for (tty, podman, stream) in [
        (false, false, framed.as_slice()),
        (true, true, &framed),
        (true, false, unframed.as_bytes()),
    ] {
        for size in [1021, stream.len()] {
            let mut pieces = vec![head.clone()];
            pieces.extend(stream.chunks(size).map(<[u8]>::to_vec));
            let replies = vec![container(tty), Reply::Pieces(pieces)];
            let (fake, engine) = if podman {
                Fake::podman(replies)
            } else {
                Fake::docker(replies)
            };
            let mut logs = engine.containers(QUICK).logs(ID, &query).expect("the log");
            fake.request();
            assert_eq!(fake.request().starts_with("GET /v5.0.0/libpod/"), podman);
            let mut lines = lines(&mut logs).expect("the lines");
            lines.retain(|line| line.stream == LogStream::Stdout);
            let last = lines.pop().expect("the last line");
            assert_eq!(last, line(LogStream::Stdout, LATER));
            assert!(lines.iter().skip(1).all(|line| line.continued));
            let whole: String = lines.iter().map(|line| line.text.as_str()).collect();
            assert!(whole == format!("{FIRST}{}{}{own}", part("a"), part("b")));
        }
    }
}

#[test]
fn the_end_of_a_long_line_that_is_not_written_yet_is_marked_as_cut() {
    const TIME: &str = "2026-12-25T18:25:05.116066785Z ";
    let query = LogQuery {
        timestamps: true,
        ..LogQuery::default()
    };
    let head = b"HTTP/1.1 200 OK\r\n\r\n";
    for (tty, podman, channel, stream) in [
        (false, false, 1, LogStream::Stdout),
        (false, false, 2, LogStream::Stderr),
        (true, false, 1, LogStream::Stdout),
        (false, true, 1, LogStream::Stdout),
        (true, true, 1, LogStream::Stdout),
    ] {
        for broken in [b"".as_slice(), b"\xd1"] {
            let mut said = format!("{TIME}{}", "a".repeat(16 * 1024 - broken.len())).into_bytes();
            said.extend(broken);
            let said = match tty && !podman {
                true => said,
                false => frame(channel, &said),
            };
            let replies = vec![
                container(tty),
                Reply::Pieces(vec![[head.as_slice(), &said].concat()]),
            ];
            let (_fake, engine) = match podman {
                true => Fake::podman(replies),
                false => Fake::docker(replies),
            };
            let mut logs = engine.containers(QUICK).logs(ID, &query).expect("the log");
            let first = logs.next_line().expect("a piece").expect("a piece");
            assert_eq!(
                (first.stream, first.cut, first.continued),
                (stream, true, false)
            );
            let last = logs.next_line().expect("a piece").expect("a piece");
            assert_eq!(
                (last.stream, last.cut, last.continued),
                (stream, true, true)
            );
            assert_eq!(last.text, "a".repeat(TIME.len() - broken.len()));
            assert_eq!(logs.next_line(), Ok(None));
        }
    }
}

#[test]
fn output_without_a_line_break_neither_holds_the_call_nor_outlives_its_time() {
    let head = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
    let progress = b"\r42%".repeat(1000);
    for tty in [true, false] {
        let endless = if tty {
            progress.clone()
        } else {
            frame(2, &progress)
        };
        let (_fake, engine) = Fake::docker(vec![
            container(tty),
            Reply::Endless(head.clone(), endless),
            container(tty),
            Reply::Endless(head.clone(), frame(1, b"")),
        ]);
        let open = || {
            engine
                .containers(SHORT)
                .logs(ID, &LogQuery::default())
                .expect("the log")
        };
        let mut logs = open();
        for number in 0..100 {
            let line = logs.next_line().expect("a piece").expect("a piece");
            assert_eq!((line.cut, line.continued), (true, number > 0));
            assert_eq!(line.text.len(), 16 * 1024);
        }
        drop(logs);
        if !tty {
            let started = Instant::now();
            assert_eq!(open().next_line(), Err(Error::Timeout { sent: true }));
            assert!(started.elapsed() < Duration::from_secs(3));
        }
    }
}

#[test]
fn a_silent_log_can_be_read_on_after_the_timeout() {
    let start = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\none\n\r\n5";
    let (_fake, engine) = Fake::docker(vec![container(true), Reply::Silence(start.to_vec())]);
    let mut logs = engine
        .containers(SHORT)
        .logs(ID, &LogQuery::default())
        .expect("the log");
    assert_eq!(logs.next_line(), Ok(Some(line(LogStream::Stdout, "one"))));
    for _ in 0..2 {
        assert_eq!(logs.next_line(), Err(Error::Timeout { sent: true }));
    }
}

#[test]
fn an_error_inside_a_pull_fails_it_without_the_password() {
    const PASSWORD: &str = "pa\"ss/word";
    let auth = RegistryAuth::new("registry.example", "me", PASSWORD);
    assert!(!format!("{auth:?}").contains("word"));
    let echoed = json!({ "error": format!("login me:{PASSWORD} failed"), "errorDetail": {} });
    let progress = json!({
        "status": "Downloading", "id": "a1", "progressDetail": { "current": 1, "total": 2 },
    });
    let stream = format!("{progress}\r\n{progress}{echoed}\n");
    let (start, end) = stream.as_bytes().split_at(30);
    let (fake, engine) = Fake::docker(vec![
        chunked(&[start, end], true),
        raw(format!("HTTP/1.1 500 No\r\n\r\nlogin {echoed} failed")),
        chunked(&[start], true),
        chunked(&[format!("{progress}\r\n").as_bytes()], false),
    ]);
    let mut seen = Vec::new();
    let images = engine.images(QUICK);
    let mut pull = || {
        images.pull(
            "registry.example/app:1",
            Some(&auth),
            MINUTE,
            &mut |progress| {
                seen.push(progress);
                ControlFlow::Continue(())
            },
        )
    };
    let refused = pull().expect_err("a refused pull");
    assert!(
        matches!(&refused, Error::Refused { status: 200, message } if message == "login me:*** failed"),
        "{refused:?}"
    );
    let plain = pull().expect_err("a refused pull");
    assert!(!format!("{plain:?} {plain}").contains("word"), "{plain:?}");
    assert!(matches!(pull(), Err(Error::Broken { sent: true, .. })));
    assert_eq!(pull(), Err(cut_short()));
    assert_eq!(seen.len(), 3);
    assert_eq!((seen[0].current, seen[0].total), (Some(1), Some(2)));

    let request = fake.request();
    assert!(request.starts_with(
        "POST /v1.51/images/create?fromImage=registry.example%2Fapp&tag=1 HTTP/1.1\r\n"
    ));
    assert!(request.contains("\r\nX-Registry-Auth: "));
    assert!(!request.contains("word"));
}

#[test]
fn a_pull_stops_when_the_caller_or_the_time_says_so() {
    let head = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
    let progress = b"{\"status\":\"Downloading\"}\r\n".to_vec();
    let (_fake, engine) = Fake::docker(vec![
        Reply::Endless(head.clone(), progress.clone()),
        Reply::Endless(head, progress),
        chunked(&[&vec![b' '; 1024 * 1024 + 1], b"\n{}\n"], true),
    ]);
    let images = engine.images(QUICK);
    let mut left = 3;
    let stopped = images.pull("r.io/a:1", None, MINUTE, &mut |_| {
        left -= 1;
        if left == 0 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    assert_eq!((stopped, left), (Ok(Ending::Stopped), 0));
    let started = Instant::now();
    let late = images.pull("r.io/a:1", None, Duration::from_millis(500), &mut go_on);
    assert_eq!(late, Err(Error::Timeout { sent: true }));
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(
        images.pull("r.io/a:1", None, MINUTE, &mut go_on),
        Err(Error::TooLarge { limit: 1024 * 1024 })
    );
}

fn follow(engine: &Engine, within: Timeouts) -> (Vec<EngineEvent>, Result<Ending, Error>) {
    let mut events = Vec::new();
    let since = SystemTime::UNIX_EPOCH + Duration::from_secs(1700);
    let end = engine.events(within, Some(since), &mut |event| {
        events.push(event);
        ControlFlow::Continue(())
    });
    assert_eq!(events.first(), Some(&EngineEvent::Opened));
    events.remove(0);
    (events, end)
}

fn said(action: &str, attributes: serde_json::Value) -> String {
    json!({
        "Type": "container", "Action": action, "timeNano": 1_700_000_000_000_000_005_u64,
        "Actor": { "ID": ID, "Attributes": attributes },
    })
    .to_string()
        + "\n"
}

fn happened(action: ContainerAction, exit_code: Option<i64>) -> EngineEvent {
    EngineEvent::Container(ContainerEvent {
        id: ID.to_owned(),
        action,
        exit_code,
        at: UNIX_EPOCH + Duration::from_nanos(1_700_000_000_000_000_005),
    })
}

#[test]
fn events_are_read_from_json_cut_anywhere() {
    let podman_health =
        said("health_status", json!({})).replacen('{', "{\"HealthStatus\":\"healthy\",", 1);
    let stream = said("die", json!({ "exitCode": "137", "name": "web" }))
        + &said("exec_start: sh", json!({}))
        + &said("health_status: unhealthy", json!(null))
        + &podman_health
        + &said("remove", json!({ "containerExitCode": "1" }));
    let pieces: Vec<&[u8]> = stream.as_bytes().chunks(7).collect();
    let (fake, engine) = Fake::podman(vec![chunked(&pieces, true)]);
    let (events, end) = follow(&engine, QUICK);
    assert_eq!(end, Ok(Ending::Finished));
    assert_eq!(
        events,
        [
            happened(ContainerAction::Die, Some(137)),
            happened(ContainerAction::HealthStatus(HealthState::Unhealthy), None),
            happened(ContainerAction::HealthStatus(HealthState::Healthy), None),
            happened(ContainerAction::Destroy, None),
        ]
    );
    let request = fake.request();
    assert!(request.starts_with("GET /v1.41/events?filters=%7B"));
    assert!(request.contains("&since=1699.999999000 HTTP/1.1"));
}

#[test]
fn a_label_cannot_forge_an_exit_code_or_end_the_events() {
    let forged = said("die", json!({ "exitCode": "0" }));
    let oversized = said("start", json!({ "label": "x".repeat(1024 * 1024) }));
    let (_fake, engine) = Fake::docker(vec![chunked(
        &[oversized.as_bytes(), forged.as_bytes()],
        true,
    )]);
    let (events, end) = follow(&engine, QUICK);
    assert_eq!(end, Ok(Ending::Finished));
    assert_eq!(
        events,
        [EngineEvent::Skipped, happened(ContainerAction::Die, None)]
    );
}

#[test]
fn an_event_stream_that_ends_is_told_from_one_that_is_silent() {
    let start = said("start", json!({}));
    let half = &start.as_bytes()[..40];
    let mut silent = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    silent.extend(chunk(start.as_bytes()));
    let (_fake, engine) = Fake::docker(vec![
        chunked(&[start.as_bytes()], false),
        chunked(&[start.as_bytes(), half], true),
        Reply::Silence(silent.clone()),
        chunked(&[start.replace(ID, "web").as_bytes()], true),
        Reply::Silence(silent),
    ]);
    let (events, end) = follow(&engine, QUICK);
    assert_eq!((events.len(), end), (1, Err(cut_short())));
    let (events, end) = follow(&engine, QUICK);
    assert_eq!(events.len(), 1);
    assert!(matches!(end, Err(Error::Broken { .. })), "{end:?}");
    let (events, end) = follow(&engine, SHORT);
    assert_eq!((events.len(), end), (1, Err(Error::Timeout { sent: true })));
    let (events, end) = follow(&engine, QUICK);
    assert!(events.is_empty() && matches!(end, Err(Error::Broken { .. })));
    let end = engine.events(QUICK, None, &mut |event| match event {
        EngineEvent::Opened => ControlFlow::Continue(()),
        _ => ControlFlow::Break(()),
    });
    assert_eq!(end, Ok(Ending::Stopped));
}

#[test]
fn a_request_that_was_not_written_whole_counts_as_not_sent() {
    let within = Timeouts::new(Duration::from_millis(500), Duration::from_secs(5));
    let (fake, engine) = Fake::docker(vec![]);
    let socket = fake.socket.clone();
    std::fs::remove_file(&socket).expect("the old socket");
    let listener = UnixListener::bind(&socket).expect("a socket");
    let body = json!({ "image": "x".repeat(16 * 1024 * 1024) });
    let containers = engine.containers(within);
    let unsent = containers.create("web", &body).expect_err("nobody reads");
    assert_eq!(unsent, Error::Timeout { sent: false });
    assert!(!unsent.outcome_unknown());
    drop(listener.accept().expect("the first connection"));
    let closing = std::thread::spawn(move || drop(listener.accept()));
    let unsent = containers.create("web", &body).expect_err("closed at once");
    assert!(
        matches!(unsent, Error::Broken { sent: false, .. }),
        "{unsent:?}"
    );
    closing.join().expect("closed");
}

#[test]
#[cfg(target_os = "linux")]
fn a_full_queue_of_the_socket_does_not_hold_the_connection() {
    use socket2::{Domain, SockAddr, Socket, Type};

    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("engine.sock");
    let listener = Socket::new(Domain::UNIX, Type::STREAM, None).expect("a socket");
    listener
        .bind(&SockAddr::unix(&path).expect("an address"))
        .expect("bound");
    listener.listen(0).expect("listening");
    let _waiting = std::os::unix::net::UnixStream::connect(&path).expect("the one in the queue");
    let within = Timeouts::new(Duration::from_millis(500), Duration::from_secs(5));
    let started = Instant::now();
    assert_eq!(
        Engine::connect(&path, within).err(),
        Some(Error::Timeout { sent: false })
    );
    assert!(started.elapsed() < Duration::from_secs(3));
}
