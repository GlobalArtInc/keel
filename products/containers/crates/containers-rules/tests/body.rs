mod support;

use keel_containers_rules::body::{self, Assigned, NoIds, Prepared, StoredFile};
use keel_containers_rules::names::{Digest, Name, OperationId};
use keel_containers_rules::policy::Policy;
use serde_json::{Value, json};
use support::{DIGEST, OPERATION, full, full_policy, keys, policy, small, spec, with};

fn stored(name: &str) -> StoredFile {
    StoredFile::new(
        Name::new(name).unwrap(),
        "shop",
        &Digest::of(name.as_bytes()),
    )
    .unwrap()
}

fn assigned(policy: &Policy) -> Assigned {
    Assigned {
        operation: OperationId::new(OPERATION).unwrap(),
        ids: policy.id_range().slot(7),
        image: Digest::new(DIGEST).unwrap(),
        image_labels: vec![
            "scheduler.enabled".to_owned(),
            "io.containers.autoupdate".to_owned(),
            "org.opencontainers.image.title".to_owned(),
            "org.opencontainers.image.version".to_owned(),
            "com.example.kept".to_owned(),
        ],
        files: vec![stored("config.json"), stored("db-password")],
    }
}

fn prepared(description: Value, policy: &Policy) -> Prepared {
    Prepared::new(spec(description), policy, assigned(policy)).expect("nothing is refused")
}

#[test]
fn the_whole_description_reaches_docker() {
    let prepared = prepared(full(), &full_policy());
    insta::assert_json_snapshot!("docker_full", body::docker(&prepared));
}

#[test]
fn the_whole_description_reaches_podman() {
    let prepared = prepared(full(), &full_policy());
    insta::assert_json_snapshot!("podman_full", body::podman(&prepared).unwrap());
}

#[test]
fn the_smallest_description_gets_nothing_it_did_not_ask_for() {
    let prepared = prepared(small(), &policy(json!({})));
    insta::assert_json_snapshot!("docker_small", body::docker(&prepared));
    insta::assert_json_snapshot!("podman_small", body::podman(&prepared).unwrap());
}

#[test]
fn the_engine_never_restarts_a_container_by_itself() {
    for restart in ["no", "on-failure", "always"] {
        let prepared = prepared(with("restart", json!(restart)), &policy(json!({})));
        assert_eq!(
            body::docker(&prepared)["HostConfig"]["RestartPolicy"],
            json!({ "Name": "no" })
        );
        assert_eq!(
            body::podman(&prepared).unwrap()["restart_policy"],
            json!("no")
        );
    }
}

#[test]
fn a_switched_off_health_check_carries_nothing_else() {
    let off = with("health", json!({ "test": ["NONE"], "interval": 5 }));
    let prepared = prepared(off, &policy(json!({})));
    assert_eq!(
        body::docker(&prepared)["Healthcheck"],
        json!({ "Test": ["NONE"] })
    );
}

#[test]
fn podman_gets_no_container_without_its_own_ids() {
    let policy = policy(json!({}));
    let without = Assigned {
        ids: None,
        ..assigned(&policy)
    };
    let prepared = Prepared::new(spec(small()), &policy, without).unwrap();
    assert_eq!(body::podman(&prepared), Err(NoIds));
}

#[test]
fn what_is_refused_never_becomes_a_body() {
    let policy = policy(json!({}));
    let refused = |description, assigned| {
        let refusals = Prepared::new(spec(description), &policy, assigned).unwrap_err();
        keys(&refusals)
            .into_iter()
            .map(|(key, _)| key.to_owned())
            .collect::<Vec<_>>()
    };
    let host = with("networks", json!([{ "name": "host" }]));
    assert_eq!(refused(host, assigned(&policy)), ["network_reserved"]);

    let other = Assigned {
        image: Digest::of(b"other"),
        ..assigned(&policy)
    };
    let pinned = with(
        "image",
        json!({ "reference": "docker.io/library/ghost:6", "digest": DIGEST }),
    );
    assert_eq!(refused(pinned, other.clone()), ["image_digest"]);
    let pinned = with(
        "image",
        json!({ "reference": format!("docker.io/library/ghost@{DIGEST}") }),
    );
    assert_eq!(refused(pinned, other), ["image_digest"]);

    let file = with(
        "files",
        json!([{ "name": "nobody-put-it", "target": "/a" }]),
    );
    assert_eq!(refused(file, assigned(&policy)), ["file_missing"]);
}

#[test]
fn a_file_lies_under_its_owner_and_its_hash() {
    let file = stored("config.json");
    let hash = Digest::of(b"config.json");
    assert_eq!(
        file.path(),
        format!("/var/lib/keel-containers/files/shop/{}", hash.hex())
    );
    for owner in ["", ".", "..", "a/b", "../x", "a\0", &"a".repeat(65)] {
        assert!(
            StoredFile::new(Name::new("a").unwrap(), owner, &hash).is_err(),
            "{owner:?}"
        );
    }
}
