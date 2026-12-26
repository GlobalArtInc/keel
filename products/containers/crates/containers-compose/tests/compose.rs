use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use keel_containers_compose::{
    Action, Comparison, Difference, DifferenceKind, EXPANSION_LIMIT, FILE_LIMIT, Input, KEYS,
    Place, REFUSAL_LIMIT, Refusal, Restart, Running, RunningMount, RunningMountKind, RunningPort,
    RunningVariable, Stack, StoredFile, Thing, Value, Variable, against_running, changes,
    is_file_name, read, read_env, read_partly, replace_image,
};
use proptest::prelude::*;

const PASSWORD: &str = "hunter2-very-secret";

fn variable(name: &str, value: &str, secret: bool) -> Variable {
    Variable {
        name: name.into(),
        value: value.into(),
        secret,
    }
}

fn variables() -> Vec<Variable> {
    vec![
        variable("PUBLIC_URL", "https://shop.example.com", false),
        variable("MOTTO_WORDS", "two words", false),
        variable("DB_PASSWORD", PASSWORD, true),
        variable("DB_PASS", PASSWORD, true),
        variable("PAYMENT_KEY", PASSWORD, true),
        variable("REDIS_PASSWORD", PASSWORD, true),
    ]
}

fn stored<'a>(name: &'a str, content: &'a str, secret: bool) -> StoredFile<'a> {
    StoredFile {
        name,
        content: content.as_bytes(),
        sha256: "e3b0c442",
        secret,
    }
}

fn read_files(text: &str, files: &[StoredFile<'_>]) -> Result<Stack, Vec<Refusal>> {
    read(&Input {
        text,
        name: "wiki",
        variables: &variables(),
        files,
        adopting: false,
    })
}

fn read_with(text: &str, adopting: bool) -> Result<Stack, Vec<Refusal>> {
    let files = [
        stored("nginx.conf", "", false),
        stored("site.conf", "", false),
        stored("token", PASSWORD, true),
        stored(".env", "SMTP_PASSWORD=smtp-hunter2-very-secret\n", true),
        stored("app.env", "NUMBER=16\nMODE=fast # why\n", false),
    ];
    let variables = variables();
    read(&Input {
        text,
        name: "wiki",
        variables: &variables,
        files: &files,
        adopting,
    })
}

fn stack(text: &str) -> Stack {
    match read_with(text, false) {
        Ok(stack) => stack,
        Err(refusals) => panic!("{refusals:#?}"),
    }
}

fn files(kind: &str) -> Vec<(String, String)> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/files")
        .join(kind);
    let mut paths: Vec<PathBuf> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            (name, fs::read_to_string(path).unwrap())
        })
        .collect()
}

fn file(name: &str) -> String {
    let mut files = files("ok").into_iter();
    files.find(|(other, _)| other == name).unwrap().1
}

fn places(refusals: &[Refusal]) -> BTreeSet<(usize, String)> {
    refusals
        .iter()
        .map(|refusal| {
            let key = refusal.key.strip_prefix("containers.compose.").unwrap();
            (refusal.line, key.to_owned())
        })
        .collect()
}

fn marked(text: &str) -> BTreeSet<(usize, String)> {
    text.lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let (_, key) = line.split_once("# refused: ")?;
            Some((index + 1, key.trim().to_owned()))
        })
        .collect()
}

#[test]
fn understood_files() {
    for (name, text) in files("ok") {
        let stack = stack(&text);
        insta::assert_json_snapshot!(format!("ok-{name}"), stack);
        assert!(!format!("{stack:?}").contains(PASSWORD), "{name}");
        let out = serde_json::to_string(&stack).unwrap();
        assert!(!out.contains(PASSWORD), "{name}");
    }
}

#[test]
fn refused_files_name_every_line() {
    for (name, text) in files("refused") {
        let refusals = read_with(&text, false).unwrap_err();
        assert_eq!(places(&refusals), marked(&text), "{name}");
        assert!(refusals.is_sorted_by_key(|refusal| (refusal.line, refusal.column)));
        assert!(!format!("{refusals:?}").contains(PASSWORD), "{name}");
        insta::assert_json_snapshot!(format!("refused-{name}"), refusals);
    }
}

fn app(rest: &str) -> String {
    format!("services:\n  app:\n    image: app\n{rest}")
}

fn limit_cases() -> Vec<(&'static str, usize, String)> {
    let bomb: String = (1..=9)
        .map(|level| {
            let previous = format!("*a{},", level - 1).repeat(9);
            format!("x-{level}: &a{level} [{previous}]\n")
        })
        .collect();
    let nested = |depth: usize| {
        app(&format!(
            "x-deep: {}{}\n",
            "[".repeat(depth),
            "]".repeat(depth)
        ))
    };
    let many = |count: usize, line: fn(usize) -> String| (0..count).map(line).collect::<String>();
    vec![
        ("too_large", 1, " ".repeat(FILE_LIMIT + 1)),
        ("control_character", 4, app("    user: \"a\0b\"\n")),
        ("control_character", 4, app("    user: a\u{202e}b\n")),
        ("control_character", 4, app("    command: [\"a\\0b\"]\n")),
        ("too_deep", 4, nested(32)),
        ("too_many_nodes", 5, format!("x-0: &a0 [lol, lol]\n{bomb}")),
        (
            "too_many_services",
            1,
            format!(
                "services:\n{}",
                many(65, |n| format!("  s{n}: {{image: a}}\n"))
            ),
        ),
        (
            "too_many_variables",
            5,
            app(&format!(
                "    environment:\n{}",
                many(501, |n| format!("      V{n}: a\n"))
            )),
        ),
        (
            "too_long",
            4,
            app(&format!(
                "    command: [\"{}\"]\n",
                "x".repeat(32 * 1024 + 1)
            )),
        ),
        (
            "too_much_text",
            26,
            format!(
                "x-big: &big {}\nservices:\n  app:\n    image: app\n    command:\n{}",
                "x".repeat(200_000),
                many(30, |_| "      - *big\n".to_owned())
            ),
        ),
        (
            "too_many_mounts",
            105,
            app(&format!(
                "    tmpfs:\n{}",
                many(101, |n| format!("      - /t{n}\n"))
            )),
        ),
        (
            "too_many_ports",
            105,
            app(&format!(
                "    ports:\n{}",
                many(101, |n| format!("      - {}\n", n + 1))
            )),
        ),
        (
            "too_many_networks",
            37,
            app(&format!(
                "    networks:\n{}",
                many(33, |n| format!("      n{n}:\n"))
            )),
        ),
        (
            "too_many_aliases",
            71,
            app(&format!(
                "    networks:\n      default:\n        aliases:\n{}",
                many(65, |n| format!("          - a{n}\n"))
            )),
        ),
    ]
}

#[test]
fn limits_are_refusals() {
    for (key, line, text) in limit_cases() {
        let refusals = read_with(&text, false).unwrap_err();
        assert!(
            places(&refusals)
                .iter()
                .any(|(found, name)| name == key && *found == line),
            "{key}: {refusals:?}"
        );
    }
    assert!(
        read_with(
            &app(&format!("x-deep: {}{}\n", "[".repeat(31), "]".repeat(31))),
            false
        )
        .is_ok()
    );
}

#[test]
fn a_flood_of_mistakes_is_cut_and_says_so() {
    let text = app("")
        + &(0..1000)
            .map(|n| format!("    bad{n}: 1\n"))
            .collect::<String>();
    let refusals = read_with(&text, false).unwrap_err();
    assert_eq!(refusals.len(), REFUSAL_LIMIT + 1);
    assert_eq!(
        refusals[REFUSAL_LIMIT].key,
        "containers.compose.too_many_refusals"
    );
}

#[test]
fn every_reason_has_a_case() {
    let mut covered: BTreeSet<String> = files("refused")
        .iter()
        .flat_map(|(_, text)| marked(text))
        .map(|(_, key)| key)
        .collect();
    covered.extend(env_cases().into_iter().map(|(_, key, _, _)| key.to_owned()));
    covered.extend(limit_cases().into_iter().map(|(key, _, _)| key.to_owned()));
    covered.extend(
        [
            "too_many_refusals",
            "not_text",
            "too_many_open_files",
            "too_many_env_files",
            "too_many_items",
            "image_from_variable",
            "image_shared",
            "no_image_here",
            "secret_in_text",
            "file_not_secret",
        ]
        .map(String::from),
    );
    let known: BTreeSet<String> = KEYS
        .iter()
        .map(|key| key.strip_prefix("containers.compose.").unwrap().to_owned())
        .collect();
    assert_eq!(covered, known);
}

fn understood(text: &str) -> Vec<String> {
    let files = [stored("broken.env", "A=${", false)];
    let input = Input {
        text,
        name: "wiki",
        variables: &[],
        files: &files,
        adopting: false,
    };
    let partly = read_partly(&input).unwrap_err();
    assert_eq!(read(&input).unwrap_err(), partly.refusals);
    assert!(!partly.refusals.is_empty());
    let services = partly.services.into_iter();
    services.map(|service| service.name).collect()
}

#[test]
fn a_service_without_refusals_is_told_beside_them() {
    let text = "x-bad: &bad {user: '1', user: '2'}
services:
  zeta: {image: a, ports: ['80:80']}
  typo: {image: a, enviroment: {}}
  twice: {image: a, image: b}
  tagged: {image: a, command: !!binary aGk=}
  merged: {<<: *bad, image: a}
  absent: {image: a, volumes: ['./absent.conf:/a.conf:ro']}
  taken: {image: a, ports: ['80:81']}
  same: {image: a, container_name: wiki-zeta}
  one: {image: a, depends_on: [two]}
  two: {image: a, depends_on: [one]}
  volume: {image: a, volumes: ['data:/data']}
  network: {image: a, networks: [away]}
  config: {image: a, configs: [conf]}
  env: {image: a, env_file: broken.env}
  again: {image: a}
  again: {image: b}
  alpha: {image: a, depends_on: [typo], volumes: ['good:/data']}
volumes:
  data: {name: $NOWHERE}
  good: {}
networks:
  away: {name: host}
configs:
  conf: {file: absent.conf}
";
    assert_eq!(understood(text), ["zeta", "alpha"]);
}

#[test]
fn a_refusal_told_once_or_cut_still_counts_for_every_service() {
    let shared = "x-c: &c {user: 'a b'}
services:
  a: {<<: *c, image: a}
  b: {<<: *c, image: a}
  c: {image: a}
";
    assert_eq!(understood(shared), ["c"]);
    let flood: String = (0..=REFUSAL_LIMIT)
        .map(|n| format!("bad{n}: 1, "))
        .collect();
    let flood = format!(
        "services:\n  a: {{{flood}image: a}}\n  b: {{image: a, scale: 2}}\n  c: {{image: a, env_file: broken.env}}\n  d: {{image: a}}\n"
    );
    assert_eq!(understood(&flood), ["d"]);
    assert!(understood("services: [").is_empty());
}

#[test]
fn a_name_has_its_place() {
    let named = stack("# note\nname:  wiki\nservices: {a: {image: a}}\n");
    assert_eq!(named.name_at, Some(Place { line: 2, column: 8 }));
    assert_eq!(stack(&app("")).name_at, None);
}

#[test]
fn a_name_of_a_settings_file_is_plain() {
    let longest = "a".repeat(63);
    for name in ["nginx.conf", ".env", "A-1_b", "...", longest.as_str()] {
        assert!(is_file_name(name), "{name}");
    }
    let longer = "a".repeat(64);
    for name in [
        "",
        ".",
        "..",
        "a/b",
        "a b",
        "a\n",
        "\u{e9}",
        longer.as_str(),
    ] {
        assert!(!is_file_name(name), "{name}");
    }
    let refusals = read_with(&app("    env_file: a b.env\n"), false).unwrap_err();
    assert_eq!(refusals[0].key, "containers.compose.bad_path");
}

#[test]
fn a_misspelt_key_gets_the_right_one() {
    let refusals = read_with(&app("    enviroment: {}\n    nonsense: {}\n"), false).unwrap_err();
    assert_eq!(
        refusals[0].params.get("similar").map(String::as_str),
        Some("environment")
    );
    assert!(!refusals[1].params.contains_key("similar"));
}

#[test]
fn a_circle_names_its_lines() {
    let text = files("refused")
        .into_iter()
        .find(|(name, _)| name == "circle")
        .unwrap()
        .1;
    let refusals = read_with(&text, false).unwrap_err();
    assert_eq!(refusals[0].params["services"], "a, b, c, a");
    assert_eq!(refusals[0].params["lines"], "4, 9, 12");
}

#[test]
fn an_adopted_set_may_use_what_is_already_there() {
    let text =
        app("    volumes: [\"db:/data\"]\nvolumes:\n  db: { external: true, name: Old_db }\n");
    assert!(read_with(&text, false).is_err());
    let stack = read_with(&text, true).unwrap();
    assert_eq!(stack.volumes[0].name, "Old_db");
}

#[test]
fn hostile_shapes_end_quickly() {
    let half = FILE_LIMIT / 2;
    let list = |key: &str, item: fn(usize) -> String| {
        let items: Vec<String> = (10_000..21_000).map(item).collect();
        app(&format!("    {key}: [\"{}\"]\n", items.join("\",\"")))
    };
    let started = Instant::now();
    for text in [
        "[".repeat(FILE_LIMIT),
        "- ".repeat(half),
        "? ".repeat(half),
        "{a: ".repeat(FILE_LIMIT / 4),
        format!("[{}]", "a,".repeat(half - 1)),
        format!(
            "{{{}}}",
            (0..20_000).map(|n| format!("k{n}: ,")).collect::<String>()
        ),
        "\t".repeat(FILE_LIMIT),
        "&a ".repeat(FILE_LIMIT / 3),
        app(&format!("    command: \"{}\"\n", "${A:-".repeat(40_000))),
        app(&format!(
            "    command: \"{}\"\n",
            "$PUBLIC_URL".repeat(20_000)
        )),
        app(&format!(
            "    environment:\n{}",
            "      - $A\n".repeat(20_000)
        )),
        app(&format!("    ports: [{}]\n", "\"1-65535\",".repeat(20_000))),
        app(&(0..18_000).fold(String::new(), |text, n| text + &format!("    k{n}: 1\n"))),
        list("volumes", |n| format!("./{n}:/{n}:ro")),
        list("networks", |n| n.to_string()),
        list("cap_add", |n| format!("a{n}")),
        list("depends_on", |n| n.to_string()),
    ] {
        assert!(text.len() <= FILE_LIMIT, "{}", text.len());
        assert!(read_with(&text, false).is_err());
    }
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
}

fn many_services(count: usize, rest: &str) -> String {
    let services: String = (0..count)
        .map(|n| format!("  s{n}: {{image: a, {rest}}}\n"))
        .collect();
    format!("services:\n{services}")
}

#[test]
fn a_small_file_never_becomes_a_large_stack() {
    let started = Instant::now();
    let big = "x".repeat(116_000);
    let mentions: Vec<String> = (0..100)
        .map(|n| format!("{{source: big, target: /f{n}}}"))
        .collect();
    let text = format!(
        "x-all: &all [{}]\n{}configs:\n  big: {{content: {big}}}\n",
        mentions.join(", "),
        many_services(15, "configs: *all")
    );
    let found = stack(&text);
    assert_eq!(found.services[1].mounts.len(), 100);
    assert!(serde_json::to_string(&found).unwrap().len() < 1024 * 1024);
    let other = stack(&text.replacen("content: x", "content: y", 1));
    let found = changes(&found, &other);
    assert_eq!(found[0].reasons.len(), 1);
    assert_eq!(found[0].reasons[0].field, "configs");
    assert!(serde_json::to_string(&found).unwrap().len() < 64 * 1024);

    let long = "n".repeat(100_000);
    for (key, text) in [
        (
            "bad_name",
            format!(
                "{}volumes:\n  ? {long}\n  : {{name: short}}\n",
                many_services(1, "")
            ),
        ),
        (
            "bad_name",
            format!(
                "{}networks:\n  short: {{name: {long}}}\n",
                many_services(64, "networks: [short]")
            ),
        ),
        (
            "bad_name",
            format!("services:\n  ? {long}\n  : {{image: a, container_name: b}}\n"),
        ),
        (
            "too_long",
            format!(
                "{}configs:\n  big: {{content: \"${{V}}${{V}}${{V}}\"}}\n",
                many_services(1, "configs: [big]")
            ),
        ),
        (
            "too_much_text",
            format!(
                "x-big: &big [{long}]\n{}",
                many_services(64, "command: *big")
            ),
        ),
        (
            "too_much_text",
            format!(
                "x-big: &big {{? {long} : a}}\n{}",
                many_services(64, "labels: *big")
            ),
        ),
        (
            "too_much_text",
            format!(
                "x-a: &a [{long}]\nx-b: &b [*a, *a, *a, *a, *a, *a]\nx-c: [*b, *b, *b, *b, *b, *b, *b]\n{}",
                many_services(1, "")
            ),
        ),
    ] {
        let given = [variable("V", &big, false)];
        let refusals = read(&Input {
            text: &text,
            name: "a",
            variables: &given,
            files: &[],
            adopting: true,
        })
        .unwrap_err();
        let key = format!("containers.compose.{key}");
        assert!(
            refusals.iter().any(|refusal| refusal.key == key),
            "{key}: {refusals:?}"
        );
        assert!(serde_json::to_string(&refusals).unwrap().len() < 128 * 1024);
    }
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn an_engine_network_is_never_taken() {
    for name in [
        "host",
        "bridge",
        "none",
        "default",
        "podman",
        "ingress",
        "container:db",
    ] {
        for text in [
            format!("networks:\n  \"{name}\": {{external: true}}\n"),
            format!("networks:\n  inner: {{external: true, name: \"{name}\"}}\n"),
            format!("networks:\n  inner: {{name: \"{name}\"}}\n"),
        ] {
            let refusals = read_with(&app(&text), true).unwrap_err();
            let key = "containers.compose.reserved_network";
            assert!(refusals.iter().any(|refusal| refusal.key == key), "{text}");
        }
    }
    assert!(read_with(&app("networks:\n  default: {name: shared}\n"), true).is_ok());
}

#[test]
fn changes_tell_what_is_recreated_and_why() {
    let new = file("shop");
    let old = new.replace("1.29.4", "1.29.2").replace("384m", "256m");
    insta::assert_json_snapshot!("changes-shop", changes(&stack(&old), &stack(&new)));

    let later = stack(
        &new.replace("shop-uploads", "uploads")
            .replace("DB_HOST: db", "DB_HOST: $DB_PASSWORD"),
    );
    let found = changes(&stack(&new), &later);
    let volumes: Vec<_> = found
        .iter()
        .filter(|change| change.thing == Thing::Volume)
        .map(|change| (change.name.as_str(), change.action))
        .collect();
    assert_eq!(
        volumes,
        [
            ("shop_uploads", Action::Create),
            ("shop_shop-db-data", Action::Keep),
            ("shop_shop-uploads", Action::Unneeded),
        ]
    );
    let api = found
        .iter()
        .find(|change| change.name == "shop-api")
        .unwrap();
    assert_eq!(api.action, Action::Recreate);
    assert!(
        api.reasons
            .iter()
            .any(|reason| reason.hidden && reason.was.is_none())
    );
    assert!(!format!("{found:?}").contains(PASSWORD));
}

#[test]
fn waiting_for_another_service_recreates_nothing() {
    let new = file("shop");
    let old = new.replace("depends_on: [api]", "depends_on: [api, db]");
    let found = changes(&stack(&old), &stack(&new));
    assert_eq!(found[0].action, Action::Keep);
    assert_eq!(found[0].reasons[0].field, "depends_on");
}

#[test]
fn a_value_that_becomes_secret_or_open_is_a_change_without_the_value() {
    let with = |secret: bool| {
        let text = app("    environment:\n      KEY: ${KEY}\n");
        read(&Input {
            text: &text,
            name: "shop",
            variables: &[variable("KEY", PASSWORD, secret)],
            files: &[],
            adopting: false,
        })
        .unwrap()
    };
    for (old, new) in [(false, true), (true, false)] {
        let found = changes(&with(old), &with(new));
        assert_eq!(found[0].action, Action::Recreate);
        let reason = &found[0].reasons[0];
        assert_eq!(
            (reason.field, reason.name.as_deref()),
            ("environment", Some("KEY"))
        );
        assert!(reason.hidden && reason.was.is_none() && reason.now.is_none());
        assert!(!format!("{found:?}").contains(PASSWORD));
    }
    assert_eq!(changes(&with(true), &with(true))[0].action, Action::Keep);
}

fn running_wiki() -> Vec<Running> {
    let given = |name: &str, value: &str| RunningVariable {
        name: name.into(),
        value: Value::plain(value),
    };
    let app = Running {
        project: "wiki".into(),
        service: "app".into(),
        image: "docker.io/requarks/wiki:2.5".into(),
        ports: vec![RunningPort {
            address: Some("127.0.0.1".parse().unwrap()),
            published: Some(3000),
            target: 3000,
            protocol: keel_containers_compose::Protocol::Tcp,
        }],
        mounts: Vec::new(),
        variables: vec![
            given("DB_TYPE", "postgres"),
            given("DB_HOST", "db"),
            given("DB_USER", "wiki"),
            given("DB_PASS", PASSWORD),
        ],
    };
    let db = Running {
        project: "wiki".into(),
        service: "db".into(),
        image: "postgres:17.7".into(),
        ports: Vec::new(),
        mounts: vec![RunningMount {
            kind: RunningMountKind::Volume,
            source: "wiki_db-data".into(),
            target: "/var/lib/postgresql/data".into(),
            read_only: false,
        }],
        variables: vec![
            given("POSTGRES_USER", "wiki"),
            given("POSTGRES_PASSWORD", PASSWORD),
        ],
    };
    let mut stranger = db.clone();
    stranger.project = "other".into();
    stranger.image = "postgres:9".into();
    vec![stranger, app, db]
}

#[test]
fn a_running_set_differs_by_one_image() {
    let text = file("wiki");
    let stack = read_with(&text, true).unwrap();
    let found = against_running(&stack, &running_wiki()).differences;
    assert_eq!(
        found,
        [Difference {
            kind: DifferenceKind::Changed,
            service: "db".into(),
            field: "image",
            name: None,
            file: Some("postgres:17.6".into()),
            running: Some("postgres:17.7".into()),
            line: 15,
        }]
    );
    let kept = replace_image(&text, found[0].line, "postgres:17.7").unwrap();
    let stack = read_with(&kept, true).unwrap();
    assert_eq!(
        against_running(&stack, &running_wiki()),
        Comparison::default()
    );
}

#[test]
fn every_kind_of_difference_has_its_line() {
    let stack = read_with(&file("wiki"), true).unwrap();
    let mut running = running_wiki();
    running[1].ports[0].address = None;
    running[1].variables[3].value = Value::plain("another-secret");
    running[1].variables.push(RunningVariable {
        name: "EXTRA".into(),
        value: Value::plain("another-secret"),
    });
    running[2].service = "database".into();
    running[1].mounts.push(RunningMount {
        kind: RunningMountKind::Bind,
        source: "/opt/wiki".into(),
        target: "/wiki/data".into(),
        read_only: true,
    });
    let found = against_running(&stack, &running).differences;
    insta::assert_json_snapshot!("differences-wiki", found);
    assert!(!format!("{found:?}").contains("secret"));
    assert!(!format!("{found:?}").contains(PASSWORD));
    assert!(!format!("{running:?}").contains("another-secret"));
}

#[test]
fn a_running_file_is_the_same_only_by_its_name() {
    let text = app(
        "    volumes: [\"./nginx.conf:/etc/nginx.conf:ro\"]\n    ports: [\"0.0.0.0:80:80\", \"[::]:80:80\"]\n",
    );
    let stack = read_with(&text, true).unwrap();
    let port = |address: &str| RunningPort {
        address: Some(address.parse().unwrap()),
        published: Some(80),
        target: 80,
        protocol: keel_containers_compose::Protocol::Tcp,
    };
    for (source, same) in [
        ("/home/me/wiki/nginx.conf", true),
        ("/etc/shadow", false),
        ("/home/me/other-nginx.conf", false),
    ] {
        let running = Running {
            project: "wiki".into(),
            service: "app".into(),
            image: "app".into(),
            ports: vec![port("0.0.0.0"), port("::")],
            mounts: vec![RunningMount {
                kind: RunningMountKind::Bind,
                source: source.into(),
                target: "/etc/nginx.conf".into(),
                read_only: true,
            }],
            variables: Vec::new(),
        };
        let found = against_running(&stack, &[running]);
        assert_eq!(found.files.len(), 1);
        assert_eq!(found.files[0].source, source);
        assert_eq!(found.differences.is_empty(), same, "{found:?}");
        if let Some(difference) = found.differences.first() {
            assert_eq!(difference.running, Some(format!("{source}:ro")));
        }
    }
}

#[test]
fn an_image_is_replaced_in_place() {
    let text = "# вики\nservices:\r\n  a: {image: 'nginx:1', user: 1} # keep\n  b:\n    image:   nginx:1   # why\n  c:\n    user: a\n  d:\n    image: \"nginx:${TAG}\"\n";
    assert_eq!(
        replace_image(text, 3, "nginx:2").unwrap(),
        text.replace("'nginx:1'", "'nginx:2'")
    );
    assert_eq!(
        replace_image(text, 5, "nginx:2").unwrap(),
        text.replace("   nginx:1 ", "   nginx:2 ")
    );
    for (line, new, key) in [
        (5, "nginx:2\n    privileged: true", "bad_image"),
        (9, "nginx:2", "image_from_variable"),
        (4, "nginx:2", "no_image_here"),
        (99, "nginx:2", "no_image_here"),
    ] {
        let refusal = replace_image(text, line, new).unwrap_err();
        assert_eq!(refusal.key, format!("containers.compose.{key}"));
    }
}

#[test]
fn a_shared_image_is_not_replaced() {
    let direct = "services:\n  db:\n    image: &img pg:1\n  replica:\n    image: *img\n";
    let stack = read_files(direct, &[]).unwrap();
    let lines: Vec<_> = stack.services.iter().map(|s| s.lines["image"]).collect();
    assert_eq!(lines, [3, 5]);
    let whole = "services:\n  db: &db\n    image: pg:1\n  replica: *db\n";
    let merged = "x-common: &common\n  image: pg:1\nservices:\n  a:\n    <<: *common\n  b:\n    <<: *common\n";
    let label =
        "services:\n  a:\n    image: &img pg:1\n  b:\n    image: app\n    labels: {was: *img}\n";
    let key = "services:\n  a:\n    image: &img pg\n  b:\n    image: app\n    labels: {*img : x}\n";
    for (text, line, services) in [
        (direct, 3, "replica"),
        (direct, 5, "db"),
        (whole, 3, "db, replica"),
        (merged, 2, "a, b"),
        (label, 3, "b"),
        (key, 3, "b"),
    ] {
        let refusal = replace_image(text, line, "pg:2").unwrap_err();
        assert_eq!(refusal.key, "containers.compose.image_shared", "{text}");
        assert_eq!(refusal.params["services"], services, "{text}");
    }
    let alone = merged.replace("  b:\n    <<: *common\n", "");
    assert_eq!(
        replace_image(&alone, 2, "pg:2").unwrap(),
        alone.replace("pg:1", "pg:2")
    );
}

#[test]
fn a_secret_never_shows_up() {
    let input = variables();
    assert!(!format!("{input:?}").contains(PASSWORD));
    let text = app(
        "    hostname: a-${DB_PASSWORD}\n    ports: [\"$DB_PASSWORD\"]\n    command: a ${DB_PASSWORD}\"\n",
    );
    let refusals = read_with(&text, false).unwrap_err();
    assert!(!format!("{refusals:?}").contains(PASSWORD));
    let short = Input {
        text: &app("    environment: [\"$KEY\"]\n"),
        name: "a",
        variables: &[variable("KEY", "NAME=hidden", true)],
        files: &[],
        adopting: false,
    };
    let refusals = read(&short).unwrap_err();
    assert_eq!(refusals[0].key, "containers.compose.secret_not_allowed");
}

fn env_cases() -> Vec<(&'static str, &'static str, usize, usize)> {
    vec![
        ("A=1\n\n  name: value\n", "bad_env_line", 3, 3),
        ("export  1A=2", "bad_env_line", 1, 9),
        ("A='x' y", "bad_env_line", 1, 7),
        ("A=1\nB=\"one\ntwo", "unclosed_quote", 2, 3),
        ("A=\"one\n\\x\"", "bad_escape", 2, 1),
        ("A=\"one\ntwo $NOWHERE\"", "unknown_variable", 2, 5),
        ("A= x${NOWHERE}", "unknown_variable", 1, 5),
        ("NOWHERE", "unknown_variable", 1, 1),
        ("A=${", "bad_substitution", 1, 3),
        ("A= # empty or not", "ambiguous_value", 1, 4),
        ("A=1\nA=2", "repeated_key", 2, 1),
        ("A=1\u{0}", "control_character", 1, 4),
    ]
}

#[test]
fn dropping_all_rights_leaves_the_added_ones() {
    let rights = |text: &str| {
        let service = read_files(&app(text), &[]).unwrap().services.remove(0);
        (service.cap_drop.join(" "), service.capabilities.join(" "))
    };
    let rest = "DAC_OVERRIDE FOWNER FSETID KILL SETGID SETPCAP SETUID SYS_CHROOT";
    assert_eq!(
        rights("    cap_drop: [cap_all]\n    cap_add: [CAP_CHOWN, net_bind_service, SYS_NICE]\n"),
        (
            rest.to_owned(),
            "CHOWN NET_BIND_SERVICE SYS_NICE".to_owned()
        )
    );
    assert_eq!(
        rights("    cap_add: [CHOWN]\n    cap_drop: [Kill]\n"),
        ("KILL".to_owned(), "CHOWN".to_owned())
    );
}

#[test]
fn no_limit_is_the_largest_number_except_for_open_files() {
    let limits = |text: &str| read_files(&app(&format!("    ulimits: {{ {text} }}\n")), &[]);
    let stack = limits("memlock: -1, core: { soft: 0, hard: -1 }, nofile: 1048576").unwrap();
    let found: Vec<_> = stack.services[0]
        .ulimits
        .iter()
        .map(|limit| (limit.name.as_str(), limit.soft, limit.hard))
        .collect();
    let most = 9_223_372_036_854_775_807;
    assert_eq!(
        found,
        [
            ("memlock", most, most),
            ("core", 0, most),
            ("nofile", 1_048_576, 1_048_576),
        ]
    );
    for text in [
        "nofile: -1",
        "nofile: 1048577",
        "nofile: { soft: 5, hard: -1 }",
    ] {
        let refusals = limits(text).unwrap_err();
        assert_eq!(refusals.len(), 1, "{refusals:?}");
        assert_eq!(refusals[0].key, "containers.compose.too_many_open_files");
    }
}

#[test]
fn restart_keeps_what_keel_can_do_and_notes_the_rest() {
    for (text, restart, noted) in [
        ("unless-stopped", Restart::Always, false),
        ("always", Restart::Always, false),
        ("on-failure", Restart::OnFailure, false),
        ("on-failure:5", Restart::OnFailure, true),
    ] {
        let stack = read_files(&app(&format!("    restart: {text}\n")), &[]).unwrap();
        assert_eq!(stack.services[0].restart, restart, "{text}");
        let keys: Vec<_> = stack.notes.iter().map(|note| note.key).collect();
        let expected: &[&str] = if noted {
            &["containers.compose.restart_attempts_ignored"]
        } else {
            &[]
        };
        assert_eq!(keys, expected, "{text}");
    }
}

#[test]
fn an_env_file_is_read_like_compose_does() {
    let text = "\u{feff}# comment\r\n\r\nPLAIN = a b  # tail\r\nHASH=a#b\nexport EMPTY=\nQ=\"x\\ty \\\"z\\\" \\$PLAIN \\\\ $PLAIN\" # c\n\
        SINGLE='$PLAIN\\n \\'s'\nMANY=\"one\ntwo\"\nREF=${HASH}-$$-${NO:-d}\nRAW=a\\tb\n";
    let found = read_env(text).unwrap();
    let found: Vec<(&str, &str)> = found
        .iter()
        .map(|variable| (variable.name.as_str(), variable.value.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            ("PLAIN", "a b"),
            ("HASH", "a#b"),
            ("EMPTY", ""),
            ("Q", "x\ty \"z\" $PLAIN \\ a b"),
            ("SINGLE", "$PLAIN\\n 's"),
            ("MANY", "one\ntwo"),
            ("REF", "a#b-$-d"),
            ("RAW", "a\\tb"),
        ]
    );
}

#[test]
fn a_broken_env_file_names_the_file_and_the_place() {
    let compose = app("    env_file: broken.env\n");
    for (text, key, line, column) in env_cases() {
        let refusals = read_files(&compose, &[stored("broken.env", text, false)]).unwrap_err();
        let found = &refusals[0];
        assert_eq!(found.key, format!("containers.compose.{key}"), "{text}");
        assert_eq!((found.line, found.column), (line, column), "{text}");
        assert_eq!(found.file.as_deref(), Some("broken.env"));
        assert_eq!(refusals.len(), 1, "{refusals:?}");
    }
    let file = StoredFile {
        content: b"A=\xff",
        ..stored("broken.env", "", false)
    };
    let refusals = read_files(&compose, &[file]).unwrap_err();
    assert_eq!(refusals[0].key, "containers.compose.not_text");
}

#[test]
fn a_hostile_env_file_ends_quickly() {
    let services: String = (0..64)
        .map(|n| format!("  s{n}: {{image: a, env_file: big.env}}\n"))
        .collect();
    let started = Instant::now();
    for (text, key) in [
        ("A=1\n".repeat(FILE_LIMIT / 4), "repeated_key"),
        ("#\n".repeat(FILE_LIMIT / 2), "too_much_text"),
        (format!("A=\"{}\"", "\\n".repeat(100_000)), "too_long"),
        (format!("A=\"{}", "\n".repeat(200_000)), "unclosed_quote"),
        (format!("A={}", "$PUBLIC_URL".repeat(20_000)), "too_long"),
        ("A\n".repeat(FILE_LIMIT / 2), "unknown_variable"),
        (" ".repeat(FILE_LIMIT + 1), "too_large"),
        (
            (0..600).map(|n| format!("A{n}=1\n")).collect(),
            "too_many_variables",
        ),
    ] {
        let compose = format!("services:\n{services}");
        let refusals = read_files(&compose, &[stored("big.env", &text, false)]).unwrap_err();
        let key = format!("containers.compose.{key}");
        assert!(refusals.iter().any(|refusal| refusal.key == key), "{key}");
    }
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn every_list_has_a_limit() {
    let started = Instant::now();
    let list = |count: usize| -> String {
        let items: Vec<String> = (0..count).map(|n| format!("{n:x}")).collect();
        items.join(",")
    };
    let map = |count: usize| -> String { (0..count).map(|n| format!("k{n}: ,")).collect() };
    let mut cases = vec![(
        "too_many_env_files",
        app(&format!("    env_file: [{}]\n", list(40_000))),
    )];
    cases.push((
        "too_many_env_files",
        app(&format!("    env_file: [{}]\n", list(33))),
    ));
    for (key, limit) in [
        ("depends_on", 64),
        ("cap_add", 256),
        ("cap_drop", 256),
        ("labels", 256),
        ("command", 256),
        ("entrypoint", 256),
        ("security_opt", 256),
    ] {
        for count in [limit + 1, 40_000] {
            let text = app(&format!("    {key}: [{}]\n", list(count)));
            cases.push(("too_many_items", text));
        }
    }
    let words = "a ".repeat(257);
    cases.push(("too_many_items", app(&format!("    command: {words}\n"))));
    let test = format!("    healthcheck: {{test: [CMD, {}]}}\n", list(256));
    cases.push(("too_many_items", app(&test)));
    for section in ["volumes", "networks", "configs", "secrets"] {
        let text = app(&format!("{section}: {{{}}}\n", map(257)));
        cases.push(("too_many_items", text));
    }
    for (key, text) in cases {
        assert!(text.len() <= FILE_LIMIT);
        let refusals = read_with(&text, false).unwrap_err();
        let key = format!("containers.compose.{key}");
        assert_eq!(refusals.len(), 1, "{refusals:?}");
        assert_eq!(refusals[0].key, key);
    }
    let files: Vec<String> = (0..32).map(|n| format!("e{n}")).collect();
    let files: Vec<StoredFile<'_>> = files.iter().map(|name| stored(name, "", false)).collect();
    let names: Vec<&str> = files.iter().map(|file| file.name).collect();
    let text = app(&format!(
        "    env_file: [{}]\n    command: [{}]\n",
        names.join(","),
        "a,".repeat(256)
    ));
    assert!(read_files(&text, &files).is_ok());
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_secret_is_never_written_in_the_text() {
    let read = |body: &str, secret: bool| {
        let text = app(&format!(
            "    secrets: [key]\nsecrets:\n  key:\n    {body}\n"
        ));
        read_files(&text, &[stored("key", PASSWORD, secret)])
    };
    for body in [
        "content: hunter2",
        "content: 12345",
        "content: ${PUBLIC_URL}",
        "content: ${NOWHERE:-hunter2}",
        "content: hunter2${",
    ] {
        let refusals = read(body, true).unwrap_err();
        assert_eq!(refusals.len(), 1, "{refusals:?}");
        assert_eq!(refusals[0].key, "containers.compose.secret_in_text");
        assert_eq!((refusals[0].line, refusals[0].column), (7, 14));
        assert_eq!(refusals[0].params["name"], "key");
        assert_eq!(refusals[0].params.len(), 1);
    }
    let flood: String = (0..REFUSAL_LIMIT).map(|n| format!("bad{n}: 1\n")).collect();
    let text = app(&format!("{flood}secrets: {{key: {{content: hunter2}}}}\n"));
    let refusals = read_files(&text, &[]).unwrap_err();
    let mut keys = refusals.iter().map(|refusal| refusal.key);
    assert!(keys.any(|key| key == "containers.compose.secret_in_text"));
    let refusals = read("file: ./key", false).unwrap_err();
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert_eq!(refusals[0].key, "containers.compose.file_not_secret");
    assert_eq!(refusals[0].file.as_deref(), Some("key"));
    for body in ["content: user:${DB_PASSWORD}", "file: ./key"] {
        assert!(read(body, true).is_ok(), "{body}");
    }
}

#[test]
fn a_broken_secret_file_shows_nothing_of_itself() {
    let text = "A=pa$sword\nB=x${sword\nsword\n";
    let compose = app("    env_file: s.env\n");
    let refusals = read_files(&compose, &[stored("s.env", text, true)]).unwrap_err();
    assert_eq!(refusals.len(), 3);
    assert!(!format!("{refusals:?}").contains("sword"));
    assert!(!format!("{:?}", read_env(text).unwrap_err()).contains("sword"));
    assert!(!format!("{:?}", stored("s.env", text, true)).contains("sword"));

    let bare = "PUBLIC_URL\nNOWHERE\n";
    let refusals = read_files(&compose, &[stored("s.env", bare, true)]).unwrap_err();
    let refusals: Vec<_> = refusals
        .iter()
        .map(|refusal| (refusal.key, refusal.line, refusal.params.is_empty()))
        .collect();
    let key = "containers.compose.bad_env_line";
    assert_eq!(refusals, [(key, 1, true), (key, 2, true)]);
}

fn values(stack: &Stack) -> Vec<(&str, &str, bool)> {
    let mut found: Vec<(&str, &str, bool)> = stack.services[0]
        .variables
        .iter()
        .map(|v| (v.name.as_str(), v.value.expose(), v.value.is_secret()))
        .collect();
    found.sort_unstable();
    found
}

#[test]
fn the_strongest_source_of_a_variable_wins() {
    let text = app(
        "    env_file: [one.env, { path: absent.env, required: false }, two.env]\n    environment: { C: file, D: \"\" }\n",
    );
    let files = [
        stored("one.env", "A=1\nB=1\nC=1\nD=1\nPUBLIC_URL\n", false),
        stored(
            "two.env",
            "B=2\nE=$A-$C-$B\nF=$DB_PASSWORD\nPUBLIC_URL=x\nG=$PUBLIC_URL\n",
            false,
        ),
    ];
    let stack = read_files(&text, &files).unwrap();
    assert_eq!(
        values(&stack),
        [
            ("A", "1", false),
            ("B", "2", false),
            ("C", "file", false),
            ("D", "", false),
            ("E", "1-file-2", false),
            ("F", PASSWORD, true),
            ("G", "https://shop.example.com", false),
            ("PUBLIC_URL", "x", false),
        ]
    );
    assert!(stack.services[0].env_files[1].missing);
}

#[test]
fn new_content_of_a_file_recreates_its_container() {
    let text = app("    env_file: s.env\n    volumes: [\"./nginx.conf:/etc/nginx.conf:ro\"]\n");
    let read = |env: &str, sha256: &str| {
        let conf = StoredFile {
            sha256,
            ..stored("nginx.conf", "", false)
        };
        read_files(&text, &[stored("s.env", env, false), conf]).unwrap()
    };
    let old = read("A=old\nB=same\n", "aa");
    let found = changes(&old, &read("A=new\nB=same\nC=more\n", "bb"));
    assert_eq!(found[0].action, Action::Recreate);
    let reasons: Vec<_> = found[0]
        .reasons
        .iter()
        .map(|reason| (reason.field, reason.name.as_deref().unwrap_or_default()))
        .collect();
    assert_eq!(
        reasons,
        [
            ("environment", "A"),
            ("environment", "C"),
            ("file_content", "nginx.conf"),
        ]
    );
    assert!(
        found[0]
            .reasons
            .iter()
            .all(|reason| reason.hidden && reason.was.is_none() && reason.now.is_none())
    );
    assert_eq!(changes(&old, &old)[0].action, Action::Keep);
}

#[test]
fn a_secret_env_file_is_one_reason_without_its_names() {
    let read = |rest: &str, env: &str| {
        let files = [stored("s.env", env, true)];
        read_files(&app(rest), &files).unwrap()
    };
    let with = "    env_file: s.env\n    environment: { OWN: a }\n";
    let both = format!("{with}    volumes: [\"./s.env:/run/s.env:ro\"]\n");
    let without = "    environment: { OWN: a }\n";
    let old = read(with, "HIDDEN_NAME=old\n");
    for (rest, env, reasons) in [
        (with, "HIDDEN_NAME=old\n", vec![]),
        (
            with,
            "HIDDEN_NAME=new\nMORE=1\n",
            vec![("file_content", "s.env")],
        ),
        (
            without,
            "",
            vec![("env_file", ""), ("file_content", "s.env")],
        ),
    ] {
        let found = changes(&old, &read(rest, env)).remove(0);
        let told: Vec<_> = found
            .reasons
            .iter()
            .map(|reason| (reason.field, reason.name.as_deref().unwrap_or_default()))
            .collect();
        assert_eq!(told, reasons);
        let action = if reasons.is_empty() {
            Action::Keep
        } else {
            Action::Recreate
        };
        assert_eq!(found.action, action);
        assert!(!format!("{found:?}").contains("HIDDEN_NAME"));
    }
    let old = read(&both, "HIDDEN_NAME=old\n");
    let found = changes(&old, &read(&both, "HIDDEN_NAME=new\n")).remove(0);
    assert_eq!(found.reasons.len(), 1, "{found:?}");
}

proptest! {
    #[test]
    fn any_env_text_is_read_or_refused(text in "([A-C]|=|\"|'|\\$|\\{|\\}|\\\\|n|#| |\\n|\\r\\n|é|export ){0,40}") {
        let _ = read_env(&text);
    }

    #[test]
    fn any_text_is_read_or_refused(text in any::<String>()) {
        let _ = read_with(&text, false);
    }

    #[test]
    fn any_mix_of_yaml_is_read_or_refused(
        parts in prop::collection::vec(
            prop::sample::select(vec![
                "services:", "\n", "\n  ", "\n    ", "app:", "image: a", "- ", "[", "]", "{", "}",
                "&a ", "*a", "<<: ", "$", "${", "A:-", "\"", "'", "|", ">", "#", ": ", ",", "\t",
                "---", "volumes:", "ports:", "environment:", "é", "!!str ", "? ", "command: ", "a",
            ]),
            0..60,
        ),
    ) {
        let text = parts.concat();
        let checked = read_with(&text, false);
        if let Err(refusals) = checked {
            prop_assert!(!refusals.is_empty() && refusals.len() <= REFUSAL_LIMIT + 1);
        }
        let _ = replace_image(&text, 2, "nginx:2");
    }

    #[test]
    fn a_value_stays_inside_its_node(value in "[^\\x00]{0,40}") {
        let text = app("    command: [\"$V\", end]\n    environment: {A: $V, B: \"${V:-x}\"}\n    labels: [\"a=$V\"]\n");
        let given = [variable("V", &value, false)];
        let stack = read(&Input { text: &text, name: "a", variables: &given, files: &[], adopting: false }).unwrap();
        let app = &stack.services[0];
        let command: Vec<&str> = app.command.as_ref().unwrap().iter().map(Value::expose).collect();
        prop_assert_eq!(command, [value.as_str(), "end"]);
        prop_assert_eq!(app.variables.len(), 2);
        prop_assert_eq!(app.variables[0].value.expose(), value.as_str());
        prop_assert_eq!(app.labels.len(), 1);
        prop_assert_eq!(app.labels[0].value.expose(), value.as_str());
    }
}

#[test]
fn expansion_is_counted_in_nodes() {
    let items = EXPANSION_LIMIT / 10;
    let text = |uses: usize| {
        app(&format!(
            "x-list: &list [{}]\nx-uses: [{}]\n",
            "a,".repeat(items - 1),
            "*list,".repeat(uses)
        ))
    };
    assert!(read_with(&text(10), false).is_ok());
    assert!(read_with(&text(11), false).is_err());
}
