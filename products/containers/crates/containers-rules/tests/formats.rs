use std::fmt::Debug;

use keel_containers_rules::names::{
    AdoptedName, CapabilityName, ContainerId, ContainerPath, Digest, FileName, Folder, Hostname,
    ImageRef, LabelName, Name, NetworkId, OperationId, Registry, RunAs, Shell, Text, VariableName,
};
use proptest::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const HASH: &str = "4f1c09e2a92e4f1c09e2a92e4f1c09e2a92e4f1c09e2a92e4f1c09e2a92eabcd";

fn kept<T: DeserializeOwned + Serialize>(text: &str) -> bool {
    match serde_json::from_value::<T>(json!(text)) {
        Ok(value) => {
            assert_eq!(serde_json::to_value(value).unwrap(), json!(text));
            true
        }
        Err(_) => false,
    }
}

#[track_caller]
fn holds<T: DeserializeOwned + Serialize>(accepted: &[&str], refused: &[&str]) {
    for text in accepted {
        assert!(kept::<T>(text), "{text:?} is refused");
    }
    for text in refused {
        assert!(!kept::<T>(text), "{text:?} is accepted");
    }
}

#[test]
fn an_id_is_the_whole_hash() {
    holds::<ContainerId>(
        &[HASH],
        &[
            "",
            &HASH[1..],
            &HASH.to_uppercase(),
            &format!("{HASH}0"),
            "../../containers/x",
        ],
    );
}

#[test]
fn a_name_cannot_leave_its_folder_or_its_request() {
    let longest = "a".repeat(63);
    let too_long = "z".repeat(64);
    let refused = [
        "",
        ".",
        "..",
        "a..b",
        "../../etc/cron.d/x",
        "a/b",
        "-a",
        "_a",
        "a b",
        "a\0",
        "a\r\n",
        "a?b",
        "a#b",
        "a%2fb",
        "container:a",
        "\u{430}",
        &too_long,
    ];
    holds::<Name>(&["a", "0", "shop_db-data.1", "a.", &longest], &refused);
    holds::<Name>(&[], &["Shop"]);
    holds::<AdoptedName>(&["Shop", "a", &longest], &refused);
}

#[test]
fn a_file_is_named_as_people_name_it_and_never_as_a_path() {
    let longest = "a".repeat(63);
    let too_long = "a".repeat(64);
    holds::<FileName>(
        &["Caddyfile", ".env", "_a", "-a", "a..b", "...", &longest],
        &[
            "", ".", "..", "a/b", "../a", "/a", "a\\b", "a b", "a\n", "a\0", "\u{430}", &too_long,
        ],
    );
}

#[test]
fn only_an_adopted_name_can_be_the_hash_of_a_nameless_volume() {
    let long = format!("{HASH}0");
    let upper = HASH.to_uppercase();
    let other = HASH.replace('f', "g");
    holds::<AdoptedName>(&[HASH], &[&long, &upper, &other]);
    holds::<Name>(&[], &[HASH]);
}

#[test]
fn an_image_names_its_registry_and_a_tag_or_a_digest() {
    let pinned = format!("ghcr.io/a/b@sha256:{HASH}");
    let longest = format!("docker.io/a:{}", "t".repeat(128));
    let too_long = format!("docker.io/{}:1", "a".repeat(244));
    holds::<ImageRef>(
        &[
            "docker.io/library/nginx:1.29.4",
            "registry:5000/a:1",
            "10.0.0.5:5000/a__b/c-d.e:V_1.x-y",
            &pinned,
            &longest,
        ],
        &[
            "",
            "nginx",
            "nginx:1",
            "library/nginx:1",
            "docker.io/library/nginx",
            "http://docker.io/a:1",
            "https://docker.io/a:1",
            "Docker.io/a:1",
            "docker.io/A:1",
            "docker.io//a:1",
            "docker.io/a/:1",
            "docker.io/../a:1",
            "docker.io/a:1?x=y",
            "docker.io/a#b:1",
            "docker.io/a:1\r\nHost: x",
            "docker.io/a:",
            "docker.io/a:.1",
            "docker.io:0/a:1",
            "docker.io:70000/a:1",
            "docker.io:080/a:1",
            "-a.b/c:1",
            "a..b/c:1",
            ".a/c:1",
            "[::1]:5000/a:1",
            "127.1/a:1",
            "2130706433:5000/a:1",
            "0x7f.0.0.0x1/a:1",
            "0177.0.0.1/a:1",
            "a@sha256:1",
            "docker.io/a:1@sha256:1",
            &format!("docker.io/a@sha512:{HASH}"),
            &format!("docker.io/a:1@sha256:{HASH}"),
            &format!("docker.io/a:{}", "t".repeat(129)),
            &too_long,
        ],
    );
    let image = ImageRef::new("registry.example.com:5000/shop/api:2.14.0").unwrap();
    assert_eq!(image.registry().as_str(), "registry.example.com:5000");
    assert_eq!(image.registry().host(), "registry.example.com");
    assert_eq!(image.tag(), Some("2.14.0"));
    assert_eq!(image.digest(), None);
    let digest = Digest::new(format!("sha256:{HASH}")).unwrap();
    let pinned = image.pinned(&digest);
    assert_eq!(
        pinned,
        format!("registry.example.com:5000/shop/api@sha256:{HASH}")
    );
    assert_eq!(ImageRef::new(pinned).unwrap().digest(), Some(digest));
}

#[test]
fn a_digest_is_the_hash_of_the_content() {
    holds::<Digest>(
        &[&format!("sha256:{HASH}")],
        &["", HASH, "sha256:", "sha512:00"],
    );
    assert_eq!(
        Digest::of(b"").as_str(),
        "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn a_path_in_the_container_stays_out_of_the_kernel() {
    let longest = format!("/{}", "a".repeat(1023));
    let too_long = format!("/{}", "a".repeat(1024));
    holds::<ContainerPath>(
        &[
            "/a",
            "/etc/nginx/nginx.conf",
            "/with space:ro",
            "/process",
            "/devel",
            "/...",
            &longest,
        ],
        &[
            "",
            "/",
            "a",
            "//a",
            "/a/",
            "/a//b",
            "/a/./b",
            "/a/../b",
            "/..",
            "/proc",
            "/proc/1",
            "/sys",
            "/sys/fs",
            "/dev",
            "/dev/sda",
            "/a\0b",
            "/a\nb",
            "/a\u{85}b",
            &too_long,
        ],
    );
}

#[test]
fn the_other_formats_hold() {
    let longest = "a".repeat(128);
    let too_long = "a".repeat(129);
    holds::<VariableName>(
        &["A", "_a", "mail__auth__pass", "a.b-c", &longest],
        &["", "1a", "a=b", "a b", "a\0", "-a", &too_long],
    );
    holds::<RunAs>(
        &["0", "65535", "1000:1000", "0:0"],
        &[
            "", "65536", "-1", "+1", "01", "1:", ":1", "1:2:3", "root", "1 ", "1:65536",
        ],
    );
    holds::<OperationId>(
        &["01JFZ3QK5V8N2M4R6T7W9XYZAB", "7ZZZZZZZZZZZZZZZZZZZZZZZZZ"],
        &[
            "",
            "01jfz3qk5v8n2m4r6t7w9xyzab",
            "81JFZ3QK5V8N2M4R6T7W9XYZAB",
            "01JFZ3QK5V8N2M4R6T7W9XYZAU",
            "01JFZ3QK5V8N2M4R6T7W9XYZABC",
        ],
    );
    holds::<Shell>(
        &["sh", "bash", "ash"],
        &["", "zsh", "/bin/sh", "sh -c id", "SH"],
    );
    assert_eq!(Shell::Ash.path(), "/bin/ash");
    holds::<Hostname>(
        &["a", "Shop-1.example"],
        &["", "-a", "a-", "a..b", "a_b", "a\n127.0.0.1 b"],
    );
    holds::<Registry>(
        &["docker.io", "registry:5000"],
        &["", "docker", "docker.io/a", "a.b:"],
    );
    holds::<LabelName>(
        &["a.b/c", "PODMAN_SYSTEMD_UNIT"],
        &["", "a b", "a=b", "a\n"],
    );
    holds::<CapabilityName>(&["NET_RAW", "CAP_NET_RAW"], &["", "net_raw", "_A", "ALL,X"]);
}

#[test]
fn a_folder_is_named_and_never_a_path() {
    let read = |value: Value| serde_json::from_value::<Folder>(value);
    let in_stack = read(json!({ "stack": "Shop", "folder": "data" })).unwrap();
    assert_eq!(in_stack.to_string(), "Shop/data");
    assert!(read(json!({ "folder": "app-data" })).is_ok());
    assert!(read(json!({ "stack": "shop" })).is_err());
    assert!(read(json!({ "stack": "shop", "folder": "a/b" })).is_err());
    assert!(read(json!({ "stack": "..", "folder": "a" })).is_err());
    assert!(read(json!({ "folder": "a", "path": "/etc" })).is_err());
}

#[test]
fn a_text_is_limited_and_never_printed() {
    assert!(Text::new("a".repeat(32 * 1024)).is_ok());
    assert!(Text::new("a".repeat(32 * 1024 + 1)).is_err());
    assert!(Text::new("a\0b").is_err());
    assert_eq!(
        format!("{:?}", Text::new("hunter2").unwrap()),
        "Text(7 bytes)"
    );
}

fn survives<T: DeserializeOwned + Serialize + Debug>(value: &Value) -> Result<(), TestCaseError> {
    if let Ok(read) = serde_json::from_value::<T>(value.clone()) {
        prop_assert_eq!(&serde_json::to_value(read).unwrap(), value);
    }
    Ok(())
}

fn near_a_format() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<String>(),
        "[a-zA-Z0-9_.:/@-]{0,80}",
        "[a-f0-9]{63,65}",
        "[a-z0-9.-]{1,12}(:[0-9]{1,5})?/[a-z0-9._/-]{1,12}[:@][A-Za-z0-9._:-]{1,12}",
        "[a-z.]{1,6}/[a-z]{1,4}@sha256:[a-f0-9]{64}",
        "(/[a-z.]{0,4}){0,5}",
        "[0-9]{1,6}(:[0-9]{1,6})?",
        "[0-9A-Z]{26}",
    ]
}

proptest! {
    #[test]
    fn a_text_is_refused_or_kept_as_it_is(text in near_a_format()) {
        let value = json!(text);
        survives::<ContainerId>(&value)?;
        survives::<NetworkId>(&value)?;
        survives::<Name>(&value)?;
        survives::<AdoptedName>(&value)?;
        survives::<FileName>(&value)?;
        survives::<ImageRef>(&value)?;
        survives::<Registry>(&value)?;
        survives::<Digest>(&value)?;
        survives::<ContainerPath>(&value)?;
        survives::<VariableName>(&value)?;
        survives::<RunAs>(&value)?;
        survives::<OperationId>(&value)?;
        survives::<Hostname>(&value)?;
        survives::<LabelName>(&value)?;
        survives::<CapabilityName>(&value)?;
        survives::<Shell>(&value)?;
        survives::<Text>(&value)?;
        survives::<Folder>(&json!({ "folder": text }))?;
        if let Ok(image) = ImageRef::new(text.clone()) {
            let rest = image.tag().map_or_else(
                || format!("@{}", image.digest().unwrap()),
                |tag| format!(":{tag}"),
            );
            prop_assert_eq!(format!("{}{rest}", image.repository()), text);
        }
    }
}
