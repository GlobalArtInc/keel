use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;

use keel_containers_agent::{
    ContainerRecord, Error, Folders, Host, Inside, Memory, Placed, Ranges, Storage,
};
use keel_containers_engine::Kind;
use keel_containers_rules::names::Folder;
use keel_containers_rules::policy::{IDS_PER_CONTAINER, Policy, Span};
use keel_containers_rules::taint::{HostPath, Uses};
use nix::unistd::{getegid, geteuid};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::support::{Room, container, guard, name, owner, set_mode, stack};

const FROM: u32 = 700_000_000;

struct Disk {
    room: Room,
    base: TempDir,
}

impl Disk {
    fn new() -> Self {
        let base = tempfile::tempdir().unwrap();
        set_mode(base.path(), 0o755);
        Self {
            room: Room::new(),
            base,
        }
    }

    fn host(&self) -> Host {
        Host::new(self.base.path(), owner())
    }

    fn make(&self, path: &str, mode: u32) {
        let mut whole = self.base.path().to_owned();
        for part in path.split('/').filter(|part| !part.is_empty()) {
            whole.push(part);
            if !whole.exists() {
                fs::create_dir(&whole).unwrap();
                set_mode(&whole, 0o755);
            }
        }
        set_mode(&whole, mode);
    }

    fn write(&self, path: &str, text: &str) {
        let (parent, _) = path.rsplit_once('/').unwrap();
        self.make(parent, 0o755);
        fs::write(self.base.path().join(&path[1..]), text).unwrap();
    }

    fn link(&self, target: impl AsRef<Path>, path: &str) {
        symlink(target, self.base.path().join(&path[1..])).unwrap();
    }

    fn mode(&self, path: &str) -> u32 {
        let whole = self.base.path().join(&path[1..]);
        fs::symlink_metadata(whole).unwrap().mode() & 0o7777
    }
}

fn policy(mut section: Value) -> Policy {
    section["site_users"] = json!({ "from": 100_000, "to": 165_535 });
    Policy::parse(&section).unwrap()
}

fn inside() -> Inside {
    Inside {
        uid: geteuid().as_raw().try_into().unwrap(),
        gid: getegid().as_raw().try_into().unwrap(),
    }
}

fn command(refused: Result<impl Sized, Error>) -> Option<String> {
    match refused {
        Err(Error::Open { command, .. }) => command,
        Err(other) => panic!("{other}"),
        Ok(_) => panic!("nothing was refused"),
    }
}

#[test]
fn a_folder_of_a_stack_is_made_once_and_left_as_it_is_found() {
    let disk = Disk::new();
    disk.make("/srv", 0o755);
    let store = disk.room.open();
    let lock = guard(&store);
    let (host, policy) = (disk.host(), policy(json!({})));
    let folders = Folders::new(&store, &host, &policy);
    let ensure = || folders.ensure(&lock, &stack("shop"), &name("data"), inside(), None);
    let made = Placed {
        path: "/srv/containers/shop/data".into(),
        uid: inside().uid.into(),
        gid: inside().gid.into(),
        mode: 0o750,
        made: true,
    };
    let other = Room::new().open();
    let foreign = Folders::new(&other, &host, &policy).ensure(
        &lock,
        &stack("shop"),
        &name("data"),
        inside(),
        None,
    );
    assert!(matches!(foreign, Err(Error::OtherStore)));
    assert_eq!(ensure().unwrap(), made);
    assert_eq!(disk.mode("/srv/containers"), 0o700);
    assert_eq!(disk.mode("/srv/containers/shop"), 0o700);

    disk.make("/srv/containers/shop/data", 0o777);
    let found = Placed {
        mode: 0o777,
        made: false,
        ..made
    };
    assert_eq!(ensure().unwrap(), found);
    let folder = Folder {
        stack: Some(stack("shop")),
        folder: name("data"),
    };
    assert_eq!(folders.resolve(&folder).unwrap(), found);
    disk.make("/srv/containers/shop", 0o755);
    let refused = "chmod 0700 /srv/containers/shop";
    assert_eq!(command(ensure()).as_deref(), Some(refused));
    assert_eq!(command(folders.resolve(&folder)).as_deref(), Some(refused));
}

#[test]
fn a_link_on_the_way_to_a_folder_leads_nowhere() {
    let way = [
        "/srv/containers",
        "/srv/containers/shop",
        "/srv/containers/shop/data",
    ];
    for (depth, linked) in way.into_iter().enumerate() {
        let disk = Disk::new();
        disk.make("/srv", 0o755);
        for path in &way[..depth] {
            disk.make(path, 0o700);
        }
        let elsewhere = tempfile::tempdir().unwrap();
        disk.link(elsewhere.path(), linked);
        let store = disk.room.open();
        let (host, policy) = (disk.host(), policy(json!({})));
        let refused = Folders::new(&store, &host, &policy).ensure(
            &guard(&store),
            &stack("shop"),
            &name("data"),
            inside(),
            None,
        );
        assert!(matches!(refused, Err(Error::Kind { .. })), "{linked}");
        assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    }
}

#[test]
fn a_folder_of_the_server_is_given_only_from_a_closed_directory() {
    let disk = Disk::new();
    disk.make("/opt/app/data", 0o777);
    disk.make("/opt/loose", 0o755);
    disk.link("/opt/app", "/opt/linked");
    let host = disk.host();
    let policy = policy(json!({ "folders": {
        "app": "/opt/app/data",
        "loose": "/opt/loose",
        "linked": "/opt/linked/data",
    } }));
    let store = disk.room.open();
    let folders = Folders::new(&store, &host, &policy);
    let resolve = |folder: &str| {
        folders.resolve(&Folder {
            stack: None,
            folder: name(folder),
        })
    };
    assert_eq!(
        command(resolve("app")).as_deref(),
        Some("chmod 0700 /opt/app")
    );
    disk.make("/opt/app", 0o700);
    let placed = resolve("app").unwrap();
    assert_eq!(placed.path, Path::new("/opt/app/data"));
    assert_eq!((placed.mode, placed.made), (0o777, false));
    assert_eq!(command(resolve("loose")), None);
    assert!(matches!(resolve("linked"), Err(Error::Kind { .. })));
    assert!(matches!(resolve("other"), Err(Error::UnknownFolder(_))));
}

#[test]
fn a_range_that_meets_an_account_of_the_server_is_refused_by_its_name() {
    let id_range = json!({ "from": FROM, "to": FROM + IDS_PER_CONTAINER - 1 });
    let range = policy(json!({ "id_range": id_range })).id_range();
    let check = |file: &str, line: &str, uid_range: Option<Span>| {
        let etc = tempfile::tempdir().unwrap();
        for (name, text) in [
            (
                "passwd",
                "# accounts\nroot:x:0:0:root:/root:/bin/sh\n+::::::\n",
            ),
            ("group", "root:x:0:\n\n"),
        ] {
            fs::write(etc.path().join(name), text).unwrap();
        }
        fs::write(etc.path().join(file), format!("{line}\n")).unwrap();
        Ranges::check(range, etc.path(), uid_range)
    };
    let none = "";
    for (file, line) in [
        ("subuid", none),
        ("subuid", "mag:699934464:65536"),
        ("subuid", "mag:700065536:65536"),
        ("subgid", "mag:700000000:0"),
        ("passwd", "mag:x:699999999:700065536::/:/bin/false"),
    ] {
        assert!(check(file, line, None).is_ok(), "{file}: {line}");
    }
    for (file, line) in [
        ("subuid", "mag:699934465:65536"),
        ("subgid", "mag:700065535:1"),
        ("passwd", "mag:x:700000000:100::/:/bin/false"),
        ("passwd", "mag:x:100:700000000::/:/bin/false"),
        ("group", "mag:x:700065535:"),
    ] {
        let refused = check(file, line, None).unwrap_err();
        let Error::Overlap { with, .. } = &refused else {
            panic!("{file}: {refused}");
        };
        assert!(with.starts_with("mag in "), "{with}");
        assert!(with.ends_with(file), "{with}");
    }
    for line in ["mag:many:1", "mag:700000000", "mag"] {
        let refused = check("subuid", line, None);
        assert!(matches!(refused, Err(Error::Accounts { line: 1, .. })));
    }
    let refused = check("subuid", none, Span::new(1, FROM));
    assert!(matches!(refused, Err(Error::Overlap { from: 1, .. })));
    let empty = tempfile::tempdir().unwrap();
    let refused = Ranges::check(range, empty.path(), None);
    assert!(matches!(refused, Err(Error::Missing { .. })));
}

#[test]
fn a_range_is_taken_by_a_record_and_by_the_engine_and_a_freed_one_comes_back_last() {
    let room = Room::new();
    let store = room.open();
    let lock = guard(&store);
    let etc = tempfile::tempdir().unwrap();
    for file in ["passwd", "group"] {
        fs::write(etc.path().join(file), "").unwrap();
    }
    let id_range = json!({ "from": FROM, "to": FROM + 3 * IDS_PER_CONTAINER - 1 });
    let range = policy(json!({ "id_range": id_range })).id_range();
    let ranges = Ranges::check(range, etc.path(), None).unwrap();
    let slot = |place: u32| FROM + place * IDS_PER_CONTAINER;
    let allocate = |engine: &[Span]| ranges.allocate(&lock, engine).map(|ids| ids.first());
    assert_eq!(allocate(&[]).unwrap(), slot(0));
    let recorded = ContainerRecord {
        first_id: Some(slot(0)),
        ..container()
    };
    let number = store.containers().add(&lock, &recorded).unwrap();
    assert_eq!(allocate(&[]).unwrap(), slot(1));
    assert!(store.containers().remove(&lock, number).unwrap());
    assert_eq!(allocate(&[]).unwrap(), slot(2));
    assert_eq!(allocate(&[]).unwrap(), slot(0));

    let kept = store.containers().add(&lock, &recorded).unwrap();
    let engine = |place| Span::counted(slot(place), IDS_PER_CONTAINER).unwrap();
    assert_eq!(allocate(&[engine(1)]).unwrap(), slot(2));
    assert!(matches!(
        allocate(&[engine(1), engine(2)]),
        Err(Error::NoRangeLeft { containers: 3, .. })
    ));
    fs::write(room.at(&format!("containers/{kept}.json")), "{").unwrap();
    assert!(matches!(
        allocate(&[]),
        Err(Error::BrokenRecord { file, .. }) if file == format!("{kept}.json")
    ));
}

#[test]
fn a_touched_folder_is_forgotten_when_neither_a_record_nor_the_disk_has_it() {
    let disk = Disk::new();
    disk.make("/srv/containers/shop/kept", 0o700);
    let store = disk.room.open();
    let lock = guard(&store);
    let mut record = container();
    let mount = json!({ "source": { "stack": "shop", "folder": "recorded" }, "target": "/data" });
    record.current.spec.folders = serde_json::from_value(json!([mount])).unwrap();
    store.containers().add(&lock, &record).unwrap();
    let mut uses = Uses::default();
    for folder in ["kept", "recorded", "gone"] {
        let path = HostPath::parse(&format!("/srv/containers/shop/{folder}"));
        uses.folders.insert(path.unwrap());
    }
    store.touched().add(&lock, &uses).unwrap();
    let (host, policy) = (disk.host(), policy(json!({})));
    let folders = Folders::new(&store, &host, &policy);
    let forgotten = store.touched().forget_gone_folders(&lock, &folders);
    assert_eq!(forgotten.unwrap(), 1);
    let left: Vec<String> = store
        .touched()
        .get()
        .unwrap()
        .folders
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        left,
        ["/srv/containers/shop/kept", "/srv/containers/shop/recorded"]
    );
}

#[test]
fn a_directory_of_the_engine_is_checked_where_it_really_is() {
    let disk = Disk::new();
    disk.make("/data/docker", 0o700);
    disk.make("/var/lib", 0o755);
    disk.link("/data/docker", "/var/lib/docker");
    let host = disk.host();
    let docker = Storage {
        kind: Kind::Docker,
        root_dir: "/var/lib/docker".into(),
        containerd_images: false,
    };
    host.engine_is_closed(&docker, None).unwrap();
    disk.make("/data/docker", 0o701);
    assert_eq!(
        command(host.engine_is_closed(&docker, None)).as_deref(),
        Some("chmod g-w,o-rwx /data/docker")
    );
    disk.make("/data/docker", 0o700);
    disk.make("/var/lib/containerd", 0o701);
    assert_eq!(
        command(host.engine_is_closed(&docker, None)).as_deref(),
        Some("chmod g-w,o-rwx /var/lib/containerd")
    );
    let podman = Storage {
        kind: Kind::Podman,
        ..docker.clone()
    };
    host.engine_is_closed(&podman, None).unwrap();

    assert!(host.has_room_for_images(&docker, 1).unwrap() > 0);
    let full = host.has_room_for_images(&docker, u64::MAX);
    assert!(matches!(full, Err(Error::NoRoom { path, .. }) if path == Path::new("/data/docker")));
}

#[test]
fn the_memory_of_the_server_is_read_in_bytes() {
    let disk = Disk::new();
    let read = |text: &str| {
        disk.write("/proc/meminfo", text);
        disk.host().memory()
    };
    let text = "MemTotal:        2048 kB\nMemFree: 1 kB\nMemAvailable:    1024 kB\n";
    let memory = Memory {
        total: 2 << 20,
        available: 1 << 20,
    };
    assert_eq!(read(text).unwrap(), memory);
    for broken in [
        "",
        "MemTotal: 2048 kB\n",
        "MemTotal: x kB\nMemAvailable: 1 kB\n",
    ] {
        assert!(matches!(read(broken), Err(Error::Format { .. })));
    }
}
