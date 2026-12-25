use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use keel_containers_compose::{
    Action, Difference, DifferenceKind, EXPANSION_LIMIT, FILE_LIMIT, Input, KEYS, REFUSAL_LIMIT,
    Refusal, Running, RunningMount, RunningMountKind, RunningPort, RunningVariable, Stack, Thing,
    Value, Variable, against_running, changes, read, replace_image,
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

fn read_with(text: &str, adopting: bool) -> Result<Stack, Vec<Refusal>> {
    let files = ["nginx.conf", "site.conf", "token", ".env", "app.env"].map(String::from);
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
                many(257, |n| format!("      V{n}: a\n"))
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
            1,
            format!(
                "x-big: &big {}\nservices:\n  app:\n    image: app\n    command:\n{}",
                "x".repeat(200_000),
                many(30, |_| "      - *big\n".to_owned())
            ),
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
    covered.extend(limit_cases().into_iter().map(|(key, _, _)| key.to_owned()));
    covered.extend(["too_many_refusals", "image_from_variable", "no_image_here"].map(String::from));
    let known: BTreeSet<String> = KEYS
        .iter()
        .map(|key| key.strip_prefix("containers.compose.").unwrap().to_owned())
        .collect();
    assert_eq!(covered, known);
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
    let found = against_running(&stack, &running_wiki());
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
    assert_eq!(against_running(&stack, &running_wiki()), []);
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
    let found = against_running(&stack, &running);
    insta::assert_json_snapshot!("differences-wiki", found);
    assert!(!format!("{found:?}").contains("secret"));
    assert!(!format!("{found:?}").contains(PASSWORD));
}

#[test]
fn an_image_is_replaced_in_place() {
    let text = "# вики\nservices:\r\n  a: {image: 'nginx:1', user: 1} # keep\n  b:\n    image:   &same  nginx:1   # why\n  c:\n    image: *same\n  d:\n    image: \"nginx:${TAG}\"\n";
    assert_eq!(
        replace_image(text, 3, "nginx:2").unwrap(),
        text.replace("'nginx:1'", "'nginx:2'")
    );
    assert_eq!(
        replace_image(text, 5, "nginx:2").unwrap(),
        text.replace("&same  nginx:1 ", "&same  nginx:2 ")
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

proptest! {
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
        prop_assert_eq!(app.environment.len(), 2);
        prop_assert_eq!(app.environment[0].value.expose(), value.as_str());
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
