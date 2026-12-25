use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use proptest::prelude::*;
use serde_json::{Value, json};

use super::server::{Ca, Pair, TOKEN};
use crate::credential::Credential;
use crate::kubeconfig::{Connection, Reason, Refusal, read};

fn packed(text: &str) -> String {
    STANDARD.encode(text)
}

fn file(cluster: Value, user: Value) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "Config",
        "current-context": "office",
        "clusters": [{ "name": "office-cluster", "cluster": cluster }],
        "users": [{ "name": "office-user", "user": user }],
        "contexts": [{ "name": "office", "context": { "cluster": "office-cluster", "user": "office-user" } }],
    })
}

fn cluster(ca: &Ca) -> Value {
    json!({ "server": "https://198.51.100.80:6443", "certificate-authority-data": packed(&ca.pem()) })
}

fn with(mut value: Value, key: &str, field: Value) -> Value {
    value[key] = field;
    value
}

fn yaml(value: &Value) -> String {
    serde_yaml_ng::to_string(value).unwrap()
}

fn only(file: &Value) -> Result<Connection, Vec<Reason>> {
    let mut contexts = read(&yaml(file)).unwrap();
    assert_eq!((contexts.len(), contexts[0].name.as_str()), (1, "office"));
    contexts.remove(0).connection
}

#[test]
fn a_file_that_holds_everything_itself_is_read() {
    let ca = Ca::new();
    let Pair { cert, key } = ca.issue("admin", |_| {});
    let text = yaml(&file(
        with(cluster(&ca), "insecure-skip-tls-verify", json!(false)),
        with(json!({ "token": TOKEN }), "exec", Value::Null),
    ));
    let contexts = read(&text).unwrap();
    let context = &contexts[0];
    assert_eq!((context.name.as_str(), context.current), ("office", true));
    let connection = context.connection.as_ref().unwrap();
    assert_eq!(connection.server.as_str(), "https://198.51.100.80:6443");
    assert_eq!(connection.authority.pem(), ca.pem().trim());
    assert!(matches!(&connection.credential, Credential::Token(token) if token.expose() == TOKEN));
    assert!(!format!("{contexts:?}").contains(&TOKEN[..8]));

    let user = json!({ "client-certificate-data": packed(&cert), "client-key-data": packed(&key) });
    let connection = only(&file(cluster(&ca), user)).unwrap();
    assert!(matches!(
        &connection.credential,
        Credential::ClientCertificate { key: read, .. } if read.expose() == key.trim()
    ));
    assert!(!format!("{connection:?}").contains("PRIVATE"));
}

#[test]
fn everything_that_reaches_outside_the_file_is_refused_by_name() {
    let ca = Ca::new();
    let pair = ca.issue("admin", |_| {});
    let other = ca.issue("admin", |_| {});
    let token = || json!({ "token": TOKEN });
    let path = || json!("/etc/kubernetes/pki/ca.crt");
    let in_cluster = |key: &str, value: Value| file(with(cluster(&ca), key, value), token());
    let in_user = |key: &str, value: Value| file(cluster(&ca), with(token(), key, value));
    let certified = |key: &str| json!({ "client-certificate-data": packed(&pair.cert), "client-key-data": packed(key) });
    let both = json!(packed(&format!("{}{}", pair.cert, pair.key)));
    for (file, expected) in [
        (in_user("exec", json!({ "command": "sh" })), "exec"),
        (
            in_user("auth-provider", json!({ "name": "gcp" })),
            "auth_provider",
        ),
        (in_user("client-certificate", path()), "client_certificate"),
        (in_user("client-key", path()), "client_key"),
        (in_user("tokenFile", path()), "token_file"),
        (in_user("username", json!("admin")), "username_password"),
        (in_user("password", json!("hunter2")), "username_password"),
        (in_user("as", json!("system:admin")), "impersonation"),
        (
            in_user("as-groups", json!(["system:masters"])),
            "impersonation",
        ),
        (in_user("brand-new", json!("x")), "unknown_field"),
        (
            in_cluster("certificate-authority", path()),
            "certificate_authority",
        ),
        (
            in_cluster("insecure-skip-tls-verify", json!(true)),
            "insecure_skip_tls_verify",
        ),
        (
            in_cluster("insecure-skip-tls-verify", json!("true")),
            "insecure_skip_tls_verify",
        ),
        (
            in_cluster("proxy-url", json!("http://203.0.113.9")),
            "proxy_url",
        ),
        (
            in_cluster("tls-server-name", json!("kubernetes")),
            "tls_server_name",
        ),
        (in_cluster("brand-new", json!("x")), "unknown_field"),
        (
            in_cluster("server", json!("http://198.51.100.80")),
            "server",
        ),
        (
            in_cluster("certificate-authority-data", json!("")),
            "certificate_authority_data",
        ),
        (
            in_cluster("certificate-authority-data", json!("!!")),
            "certificate_authority_data",
        ),
        (in_user("token", json!("two words")), "token"),
        (
            in_user("client-key-data", json!(packed(&pair.key))),
            "two_credentials",
        ),
        (file(cluster(&ca), json!({})), "no_credential"),
        (
            file(cluster(&ca), certified(&other.key)),
            "client_certificate_data",
        ),
        (
            file(cluster(&ca), certified("nothing")),
            "client_certificate_data",
        ),
        (
            file(
                cluster(&ca),
                with(certified(&pair.key), "client-certificate-data", both),
            ),
            "client_certificate_data",
        ),
    ] {
        let reasons = only(&file).unwrap_err();
        let keys: Vec<_> = reasons.into_iter().map(Reason::key).collect();
        assert_eq!(keys, [expected]);
    }

    let mut lost = file(cluster(&ca), token());
    lost["contexts"][0]["context"]["user"] = json!("nobody");
    assert_eq!(only(&lost).unwrap_err(), [Reason::User]);
    let mut double = file(cluster(&ca), token());
    let twin = double["clusters"][0].clone();
    double["clusters"].as_array_mut().unwrap().push(twin);
    assert_eq!(only(&double).unwrap_err(), [Reason::Cluster]);
}

#[test]
fn a_context_that_cannot_be_used_does_not_hide_the_others() {
    let ca = Ca::new();
    let mut file = file(cluster(&ca), json!({ "token": TOKEN }));
    let push = |file: &mut Value, section: &str, entry: Value| {
        file[section].as_array_mut().unwrap().push(entry);
    };
    let far = with(cluster(&ca), "proxy-url", json!("http://203.0.113.9"));
    push(
        &mut file,
        "clusters",
        json!({ "name": "far", "cluster": far }),
    );
    let user = json!({ "exec": { "command": "sh" }, "username": "admin", "password": "hunter2" });
    push(&mut file, "users", json!({ "name": "cloud", "user": user }));
    for (name, cluster, user) in [
        ("cloud", "far", "cloud"),
        ("twin", "office-cluster", "office-user"),
        ("twin", "office-cluster", "office-user"),
        ("", "office-cluster", "office-user"),
        ("two\nlines", "office-cluster", "office-user"),
        ("last", "office-cluster", "office-user"),
    ] {
        let context = json!({ "cluster": cluster, "user": user });
        push(
            &mut file,
            "contexts",
            json!({ "name": name, "context": context }),
        );
    }
    let contexts = read(&yaml(&file)).unwrap();
    let shown: Vec<_> = contexts
        .iter()
        .map(|context| {
            let reasons = context.connection.as_ref().err().cloned();
            (context.name.as_str(), reasons.unwrap_or_default())
        })
        .collect();
    let cloud = vec![Reason::Proxy, Reason::Exec, Reason::Password];
    assert_eq!(
        shown,
        [
            ("office", vec![]),
            ("cloud", cloud),
            ("twin", vec![Reason::Name]),
            ("twin", vec![Reason::Name]),
            ("", vec![Reason::Name]),
            ("twolines", vec![Reason::Name]),
            ("last", vec![]),
        ]
    );
    assert!(!format!("{contexts:?}").contains("hunter2"));
}

#[test]
fn a_file_that_is_too_large_or_unfolds_is_refused_quickly() {
    let ca = Ca::new();
    let good = yaml(&file(cluster(&ca), json!({ "token": TOKEN })));
    let nested = (0..12).fold("a0: &a0 [x, x]\n".to_owned(), |text, level| {
        let next = level + 1;
        let links = vec![format!("*a{level}"); 10].join(", ");
        format!("{text}a{next}: &a{next} [{links}]\n")
    });
    let strings = format!(
        "a: &a \"{}\"\nb: [{}]\n",
        "x".repeat(60_000),
        "*a, ".repeat(40_000)
    );
    let many = {
        let mut file = file(cluster(&ca), json!({ "token": TOKEN }));
        let context = file["contexts"][0]["context"].clone();
        file["contexts"] = (0..101)
            .map(|index| json!({ "name": format!("c{index}"), "context": context }))
            .collect();
        yaml(&file)
    };
    for (text, expected) in [
        ("x".repeat((256 << 10) + 1), Refusal::TooLarge),
        (format!("{nested}{good}"), Refusal::Anchors),
        (strings, Refusal::Anchors),
        ("[".repeat(200_000), Refusal::Unreadable),
        ("{a: ".repeat(60_000), Refusal::Unreadable),
        (
            format!("{}{}", "[".repeat(100), "a, ".repeat(80_000)),
            Refusal::Unreadable,
        ),
        (
            (0..40_000).map(|key| format!("{key:x}:\n")).collect(),
            Refusal::Empty,
        ),
        ("- ".repeat(120_000), Refusal::Unreadable),
        ("? ".repeat(120_000), Refusal::Unreadable),
        ("&a ".repeat(80_000), Refusal::Unreadable),
        (format!("{good}---\n{good}"), Refusal::Unreadable),
        (format!("%YAML 1.1\n---\n{good}"), Refusal::Unreadable),
        (
            format!("\u{feff}%TAG ! tag:a,b:\n---\n{good}"),
            Refusal::Unreadable,
        ),
        (format!("{good}kind: Config\n"), Refusal::Unreadable),
        (
            good.replace("token: ", "token: !secret "),
            Refusal::Unreadable,
        ),
        (many, Refusal::TooMany),
        ("contexts: []\n".to_owned(), Refusal::Empty),
        ("contexts: 5\n".to_owned(), Refusal::Unreadable),
        (String::new(), Refusal::Unreadable),
    ] {
        let started = Instant::now();
        assert_eq!(read(&text).unwrap_err(), expected, "{text:.60}");
        let spent = started.elapsed();
        assert!(spent < Duration::from_secs(30), "{spent:?} {text:.60}");
    }
    assert!(read(&good).is_ok());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn no_text_breaks_the_reader(
        words in prop::collection::vec(prop_oneof![
            Just("contexts:".to_owned()), Just("clusters:".to_owned()), Just("users:".to_owned()),
            Just("name: a".to_owned()), Just("context:".to_owned()), Just("cluster: a".to_owned()),
            Just("user: a".to_owned()), Just("- ".to_owned()), Just("&a ".to_owned()), Just("*a".to_owned()),
            Just("\n".to_owned()), Just("  ".to_owned()), Just("<<: *a".to_owned()), Just("!!int ".to_owned()),
            Just("---".to_owned()), Just("| ".to_owned()), "\\PC{0,8}", "[ -~\n]{0,12}",
        ], 0..60),
    ) {
        let _ = read(&words.concat());
    }

    #[test]
    fn a_stranger_field_never_passes_in_silence(
        key in "[a-zA-Z][a-zA-Z-]{0,20}",
        value in "[a-z0-9/.:]{1,20}",
        in_user in any::<bool>(),
    ) {
        let ca = Ca::new();
        let known = ["token", "server", "certificate-authority-data", "extensions", "disable-compression"];
        prop_assume!(!known.contains(&key.as_str()));
        let (mut place, mut user) = (cluster(&ca), json!({ "token": TOKEN }));
        (if in_user { &mut user } else { &mut place })[&key] = json!(value);
        let contexts = read(&yaml(&file(place, user))).unwrap();
        prop_assert!(contexts[0].connection.is_err());
        let shown = format!("{contexts:?}");
        prop_assert!(!shown.contains(&TOKEN[..8]));
    }
}
