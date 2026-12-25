use std::collections::BTreeSet;

use keel_containers_rules::gate::{EngineOperation, Operation, allowed, allowed_on_engine};
use keel_containers_rules::inspect::Engine;
use keel_containers_rules::kind::{Bounds, Kind, Network};
use keel_containers_rules::taint::{HostPath, Resource, Seen, Taint, Touched, Uses};
use serde_json::{Value, json};

use super::{bounds, docker, facts, network, path, read};

fn seen(name: &str, kind: Kind, change: impl FnOnce(&mut Value)) -> Seen {
    let (engine, mut inspect) = docker();
    let digit = name.bytes().map(u32::from).sum::<u32>() % 16;
    inspect["Id"] = json!(format!("{digit:x}").repeat(64));
    inspect["Name"] = json!(format!("/{name}"));
    inspect["NetworkSettings"]["Networks"] = json!({ "none": {} });
    inspect["HostConfig"]["NetworkMode"] = json!("none");
    change(&mut inspect);
    let mut seen = Seen::look(engine, &inspect, None, &facts(&inspect));
    if kind == Kind::Violator {
        assert_eq!(seen.verdict.kind, kind, "{name}");
    }
    seen.verdict.kind = kind;
    seen
}

fn socket() -> Value {
    json!({ "Type": "bind", "Source": "/run/docker.sock", "Destination": "/run/docker.sock",
        "Mode": "", "RW": true, "Propagation": "rprivate" })
}

fn volume(name: &str) -> Value {
    json!({ "Type": "volume", "Name": name, "Driver": "local", "Destination": "/data",
        "Source": format!("/var/lib/docker/volumes/{name}/_data"), "Mode": "z", "RW": true,
        "Propagation": "" })
}

fn folder(source: &str) -> Value {
    json!({ "Type": "bind", "Source": source, "Destination": "/data", "Mode": "", "RW": true,
        "Propagation": "rprivate" })
}

fn on(inspect: &mut Value, name: &str) {
    inspect["NetworkSettings"]["Networks"] = json!({ name: { "NetworkID": format!("{name}-id") } });
    inspect["HostConfig"]["NetworkMode"] = json!(name);
}

fn taint(containers: &[Seen], touched: &Touched, bounds: &Bounds) -> Taint {
    let networks: Vec<Network> = ["bridge", "host", "none", "n"].map(network).into();
    Taint::of(containers, &networks, touched, bounds)
}

fn plan(change: impl FnOnce(&mut Uses)) -> Seen {
    let mut uses = Uses::default();
    change(&mut uses);
    Seen::planned(Engine::Docker, "new", uses, false)
}

fn key(result: Result<(), keel_containers_rules::gate::Denied>) -> String {
    result.map_or_else(|denied| denied.key.to_owned(), |()| "yes".to_owned())
}

#[test]
fn paths_are_compared_by_their_parts() {
    let a = path("/srv/containers/a");
    assert!(path("/srv//containers/./a/b/").is_within(&a));
    assert!(!path("/srv/containers/ab").overlaps(&a));
    assert!(path("/").overlaps(&a));
    for wrong in ["", "srv", "/srv/../etc", "/srv\0"] {
        assert_eq!(HostPath::parse(wrong), None, "{wrong:?}");
    }
}

#[test]
fn a_volume_of_a_violator_is_closed() {
    let holder = seen("panel", Kind::Violator, |inspect| {
        inspect["Mounts"] = json!([socket(), volume("v")]);
    });
    let by_path = seen("backup", Kind::Violator, |inspect| {
        inspect["Mounts"] = json!([folder("/var/lib/docker/volumes/w/_data"), volume("alias")]);
    });
    let inspect = json!({ "Mounts": [
        folder("/var/lib/docker/volumes/w/_data"), volume("alias"), folder("/opt/link"),
    ] });
    let mut facts = facts(&json!({ "Mounts": [volume("w"), volume("alias")] }));
    let alias = facts.volumes.get_mut("alias").expect("a volume");
    alias.device = Some("/srv/containers/a/data".to_owned());
    for (path, real) in [
        ("/opt/link", "/srv/containers/b/data"),
        ("/srv/containers/a/data", "/srv/containers/a/data"),
        (
            "/var/lib/docker/volumes/w/_data",
            "/var/lib/docker/volumes/w/_data",
        ),
    ] {
        facts.real_paths.insert(path.to_owned(), real.to_owned());
    }
    let by_path = Seen {
        uses: Seen::look(Engine::Docker, &inspect, None, &facts).uses,
        ..by_path
    };
    let bounds = bounds();
    let taint = taint(&[holder, by_path], &Touched::default(), &bounds);
    let neighbour = taint.volume("v").expect("a neighbour");
    assert_eq!(neighbour.container.as_deref(), Some("panel"));
    assert_eq!(neighbour.resource, Resource::Volume("v".to_owned()));
    assert!(taint.volume("w").is_some());
    assert!(taint.folder(&path("/srv/containers/a/data")).is_some());
    assert!(taint.folder(&path("/srv/containers/b/data")).is_some());
    assert!(taint.folder(&path("/srv/containers/c/data")).is_none());
    assert!(taint.volume("x").is_none());

    let new = plan(|uses| {
        uses.volumes.insert("v".to_owned());
    });
    let denied = allowed(Operation::Create, &new, &taint, &bounds).expect_err("closed");
    assert_eq!(denied.key, "containers.denied.neighbour_volume");
    assert_eq!(denied.params["resource"], "v");
    assert_eq!(denied.params["neighbour"], "panel");
    assert_eq!(denied.params["why"], "containers.violation.engine_socket");
}

#[test]
fn a_violator_on_what_keel_wrote_only_stops() {
    let bounds = bounds();
    let mut touched = Touched::default();
    touched.add(
        &plan(|uses| {
            uses.volumes.insert("k".to_owned());
            uses.folders.insert(path("/srv/containers/a/data"));
        })
        .uses,
    );
    for (mount, wanted) in [
        (volume("k"), "containers.denied.reached_volume"),
        (folder("/srv"), "containers.denied.reached_folder"),
        (
            folder("/srv/containers/a/data/x"),
            "containers.denied.reached_folder",
        ),
        (volume("other"), "yes"),
    ] {
        let violator = seen("panel", Kind::Violator, |inspect| {
            inspect["Mounts"] = json!([socket(), mount]);
        });
        let taint = taint(std::slice::from_ref(&violator), &touched, &bounds);
        for operation in [Operation::Start, Operation::Restart] {
            assert_eq!(key(allowed(operation, &violator, &taint, &bounds)), wanted);
        }
        assert_eq!(
            key(allowed(Operation::Stop, &violator, &taint, &bounds)),
            "yes"
        );
        let restart = allowed_on_engine(EngineOperation::EngineRestart, &taint);
        match wanted {
            "yes" => assert_eq!(restart, Ok(())),
            _ => {
                let denied = restart.expect_err("a closed violator would come up");
                assert_eq!(denied.key, "containers.denied.engine_restart");
                assert_eq!(denied.params["container"], "panel");
                assert_eq!(denied.params["denied"], wanted);
            }
        }
    }
}

#[test]
fn a_network_of_a_violator_is_closed_until_root_trusts_it() {
    let mut bounds = bounds();
    let proxy = seen("proxy", Kind::Violator, |inspect| {
        inspect["Mounts"] = json!([socket()]);
        on(inspect, "n");
    });
    let ours = seen("web", Kind::Own, |inspect| on(inspect, "n"));
    let containers = [proxy.clone(), ours.clone()];
    let closed = taint(&containers, &Touched::default(), &bounds);
    for name in ["n", "n-id"] {
        let new = plan(|uses| {
            uses.networks.insert(name.to_owned());
        });
        let denied = allowed(Operation::Create, &new, &closed, &bounds).expect_err(name);
        assert_eq!(denied.key, "containers.denied.neighbour_network");
        assert_eq!(denied.params["resource"], "n");
    }
    assert!(closed.network("none").is_none());
    let denied = closed
        .may_start_foreign_violator(&proxy)
        .expect_err("beside a Keel container");
    assert_eq!(denied.container.as_deref(), Some("web"));

    bounds.trusted_networks = BTreeSet::from(["n".to_owned()]);
    let open = taint(&containers, &Touched::default(), &bounds);
    assert!(open.network("n").is_none() && open.network("n-id").is_none());
    assert_eq!(open.may_start_foreign_violator(&proxy), Ok(()));
}

#[test]
fn a_folder_of_a_violator_is_closed_up_and_down() {
    let bounds = bounds();
    let holder = |source: &str| {
        let holder = seen("runner", Kind::Violator, |inspect| {
            inspect["Mounts"] = json!([socket(), folder(source)]);
        });
        taint(&[holder], &Touched::default(), &bounds)
    };
    let closed = holder("/srv/containers/a/data/x");
    for (asked, tainted) in [
        ("/srv/containers/a/data", true),
        ("/srv/containers/a/data/x/y", true),
        ("/srv/containers", true),
        ("/srv/containers/a/data/xy", false),
        ("/srv/containers/a/other", false),
        ("/opt/app/data", false),
    ] {
        assert_eq!(closed.folder(&path(asked)).is_some(), tainted, "{asked}");
    }
    for above in ["/", "/srv", "/opt/app"] {
        let open = holder(above);
        assert!(
            open.folder(&path("/srv/containers/a/data")).is_none(),
            "{above}"
        );
        assert!(open.folder(&path("/opt/app/data")).is_none(), "{above}");
    }
}

#[test]
fn a_violator_inside_another_container_reaches_it() {
    let bounds = bounds();
    let host = seen("host-of-it", Kind::Foreign, |inspect| on(inspect, "n"));
    let guest = seen("guest", Kind::Violator, |inspect| {
        inspect["HostConfig"]["NetworkMode"] = json!(format!("container:{}", &host.id[..12]));
        inspect["NetworkSettings"]["Networks"] = json!({});
    });
    let containers = [host.clone(), guest.clone()];
    let around = taint(&containers, &Touched::default(), &bounds);
    assert!(around.network("n").is_some());
    let mut alone = host.clone();
    alone.uses.networks.clear();
    assert_eq!(
        around.neighbour(&alone).map(|neighbour| neighbour.resource),
        Some(Resource::Container("guest".to_owned())),
    );
    assert_eq!(around.may_start_foreign_violator(&guest), Ok(()));

    let mut ours = host;
    ours.verdict.drifted = true;
    let around = taint(&[ours, guest.clone()], &Touched::default(), &bounds);
    assert!(around.may_start_foreign_violator(&guest).is_err());
    let gone = taint(std::slice::from_ref(&guest), &Touched::default(), &bounds);
    assert!(gone.may_start_foreign_violator(&guest).is_err());
}

#[test]
fn podman_starts_what_a_container_requires() {
    let mut inspect = read("podman-libpod/foreign-plain.json");
    inspect["Dependencies"] = json!(["a".repeat(64)]);
    let seen = Seen::look(Engine::PodmanLibpod, &inspect, None, &facts(&inspect));
    assert_eq!(seen.verdict.kind, Kind::Violator);
    let taint = taint(std::slice::from_ref(&seen), &Touched::default(), &bounds());
    assert!(taint.may_start_foreign_violator(&seen).is_err());
}

#[test]
fn only_what_could_be_written_is_touched() {
    let shared = |writable| {
        let mut touched = Touched::default();
        let uses = plan(|uses| {
            uses.add_folder(path("/etc/localtime"), writable, &Default::default());
        });
        touched.add(&uses.uses);
        touched
    };
    assert_eq!(shared(false), Touched::default());
    assert!(shared(true).folders.contains(&path("/etc/localtime")));
    for order in [[true, false], [false, true]] {
        let mut touched = Touched::default();
        let twice = plan(|uses| {
            for writable in order {
                uses.add_folder(path("/opt/app/data"), writable, &Default::default());
            }
        });
        touched.add(&twice.uses);
        assert_eq!(touched.folders.len(), 1, "{order:?}");
    }
}

#[test]
fn a_path_nobody_resolved_closes_both_ways() {
    let bounds = bounds();
    let mut violator = seen("runner", Kind::Violator, |inspect| {
        inspect["Mounts"] = json!([socket()]);
    });
    let mut touched = Touched::default();
    touched.volumes.insert("k".to_owned());
    for (mount, resource) in [
        (folder("/home/link"), "/home/link"),
        (folder("/srv/../etc"), "/srv/../etc"),
        (volume("lost"), "lost"),
    ] {
        let inspect = json!({ "Mounts": [mount] });
        let mut unaware = facts(&json!({}));
        unaware.real_paths.clear();
        violator.uses = Seen::look(Engine::Docker, &inspect, None, &unaware).uses;
        let around = taint(std::slice::from_ref(&violator), &touched, &bounds);
        assert!(
            around.folder(&path("/srv/containers/a/data")).is_some(),
            "{resource}"
        );
        let denied = around
            .may_start_foreign_violator(&violator)
            .expect_err(resource);
        assert_eq!(denied.resource, Resource::Folder(resource.to_owned()));
        let untouched = taint(
            std::slice::from_ref(&violator),
            &Touched::default(),
            &bounds,
        );
        assert_eq!(untouched.may_start_foreign_violator(&violator), Ok(()));
    }
}
