use std::fs::{self, File, Permissions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;
use std::sync::Arc;

use keel::sdk::serde_json;
use sha2::{Digest, Sha256};

use super::*;
use crate::files::power;
use crate::ops::machine;
use crate::scope::{Scope, Site, spec};
use crate::testing::{FakeFacts, FakeHypervisor, new_directory};

const MACHINE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FA1";
const INSTANCE: &str = "01ARZ3NDEKTSV4RRFFQ69G5FB1";
const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f alice: \"laptop\" # \u{e9}";
const SEALED: &str = "#cloud-config\n{\n  \"preserve_hostname\": true\n}\n";
const USER_DATA: &str = "#cloud-config\npackages: [nginx]\n--=_keel_seed--\n\u{2028}\n";
const SECRETS: [&str; 5] = [
    "AAAAC3Nza",
    "saltsalt",
    "nginx",
    "YWNrYWdlczogW25naW54",
    "IiQ2JHNhbHRzYWx0",
];

struct Node(Site);

fn hash() -> String {
    format!("$6$saltsalt${}", "ab/.".repeat(22).split_at(86).0)
}

fn secrets() -> Value {
    json!({ "keys": [KEY], "password": { "hash": hash(), "ssh": true }, "userData": USER_DATA })
}

fn address(ip: &str, prefix: u8, gateway: Option<&str>, resolvers: &[&str]) -> Value {
    json!({ "ip": ip, "prefix": prefix, "gateway": gateway, "resolvers": resolvers })
}

fn args(secrets: Option<Value>) -> Value {
    json!({
        "operation": Id::generate(),
        "machine": MACHINE,
        "epoch": 10,
        "sealed": secrets.is_none(),
        "sources": {
            "instance": INSTANCE,
            "hostname": "web-01.acme.example",
            "addresses": [
                address("192.0.2.10", 24, Some("192.0.2.1"), &["198.51.100.53", "2001:db8::53"]),
                address("2001:db8::10", 64, Some("fe80::1"), &["2001:db8::53"]),
            ],
            "secrets": secrets,
        },
    })
}

impl Node {
    fn new() -> Self {
        Self::with(spec())
    }

    fn with(spec: Value) -> Self {
        let node = Self(Site::new());
        node.put(spec).unwrap();
        for folder in [node.folder(), node.set()] {
            if !folder.exists() {
                new_directory(&folder);
            }
        }
        node
    }

    fn folder(&self) -> PathBuf {
        self.0.path("local/machines").join(MACHINE)
    }

    fn set(&self) -> PathBuf {
        self.folder().join(MACHINE)
    }

    fn forget(&self, number: Id) -> Result<Value, AgentOpError> {
        let args = json!({ "operation": number, "machine": MACHINE, "epoch": 10 });
        self.run(&self.0.scope(), "vm.machine.forget", args)
    }

    fn known(&self) -> bool {
        !self.0.files("machines").is_empty()
    }

    fn put(&self, spec: Value) -> Result<Value, AgentOpError> {
        let args = json!({
            "operation": Id::generate(),
            "machine": MACHINE,
            "epoch": 10,
            "specRev": 1,
            "spec": spec,
        });
        self.run(&self.0.scope(), "vm.machine.put", args)
    }

    fn with_interfaces(interfaces: Value) -> Self {
        let mut spec = spec();
        spec["interfaces"] = interfaces;
        Self::with(spec)
    }

    fn write(&self, args: Value) -> Result<Value, AgentOpError> {
        self.run(&self.0.scope(), SEED_WRITE, args)
    }

    fn run(&self, scope: &Scope, op: &str, args: Value) -> Result<Value, AgentOpError> {
        let parts = Parts::new(
            Arc::new(|_| Box::new(FakeHypervisor::default())),
            Arc::new(FakeFacts::default()),
        );
        let known = [operations(&parts), machine::operations(&parts)].concat();
        let op = known.iter().find(|known| known.name() == op).unwrap();
        op.run(scope, args)
    }

    fn file(&self) -> PathBuf {
        let policy = self.0.policy();
        let machine = MachineId::from(MACHINE.parse::<Id>().unwrap());
        let record = Machines::of(&policy).current(machine, 10).unwrap();
        path(&policy, &record).unwrap()
    }

    fn documents(&self) -> [String; 3] {
        let image = fs::read(self.file()).unwrap();
        let files = iso::tests::opened(&image, 1);
        let texts: Vec<String> = files
            .into_iter()
            .map(|(_, bytes)| String::from_utf8(bytes).unwrap())
            .collect();
        texts.try_into().unwrap()
    }

    fn network(&self) -> Value {
        serde_json::from_str(&self.documents()[1]).unwrap()
    }

    fn holds_a_secret(&self) -> Option<PathBuf> {
        let mut places = vec![self.0.path("")];
        while let Some(place) = places.pop() {
            if place.is_dir() {
                places.extend(fs::read_dir(&place).unwrap().map(|one| one.unwrap().path()));
                continue;
            }
            let bytes = fs::read(&place).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            if SECRETS.iter().any(|secret| text.contains(secret)) {
                return Some(place);
            }
        }
        None
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().mode() & 0o7777
}

#[test]
fn a_seed_carries_the_name_the_network_the_keys_and_the_password_byte_for_byte() {
    let node = Node::new();
    node.write(args(Some(secrets()))).unwrap();
    let [meta, network, user] = node.documents();
    let key = KEY.replace('"', "\\\"");
    assert_eq!(
        meta,
        format!(
            r#"{{
  "instance-id": "{INSTANCE}",
  "local-hostname": "web-01.acme.example",
  "public-keys": [
    "{key}"
  ]
}}
"#
        )
    );
    assert_eq!(
        network,
        r#"{
  "version": 2,
  "ethernets": {
    "eth0": {
      "match": {
        "macaddress": "52:54:00:aa:00:01"
      },
      "set-name": "eth0",
      "dhcp4": false,
      "dhcp6": false,
      "accept-ra": false,
      "addresses": [
        "192.0.2.10/24",
        "2001:db8::10/64"
      ],
      "routes": [
        {
          "to": "0.0.0.0/0",
          "via": "192.0.2.1"
        },
        {
          "to": "::/0",
          "via": "fe80::1"
        }
      ],
      "nameservers": {
        "addresses": [
          "198.51.100.53",
          "2001:db8::53"
        ]
      }
    }
  }
}
"#
    );
    let parts: Vec<&str> = user.split("--=_keel_seed").collect();
    assert_eq!(parts.len(), 4);
    assert_eq!(
        parts[0],
        "Content-Type: multipart/mixed; boundary=\"=_keel_seed\"\nMIME-Version: 1.0\n\n"
    );
    assert_eq!(parts[3], "--\n");
    let decoded = [parts[1], parts[2]].map(|part| {
        let (head, body) = part.trim_start().split_once("\n\n").unwrap();
        assert!(head.contains("text/cloud-config"), "{head}");
        assert!(body.lines().all(|line| line.len() <= 76));
        String::from_utf8(STANDARD.decode(body.replace('\n', "")).unwrap()).unwrap()
    });
    let ours = decoded[0].strip_prefix("#cloud-config\n").unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(ours).unwrap(),
        json!({ "password": hash(), "chpasswd": { "expire": false }, "ssh_pwauth": true })
    );
    assert_eq!(decoded[1], USER_DATA);

    let file = node.file();
    assert_eq!(file, node.set().join("seed.iso"));
    let sum: String = Sha256::digest(fs::read(&file).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        sum,
        "5d7c980cc32b6a7972a9103ef5a2c9058fbf2ef23b3fc6d0e9f9ea96af8ed4ce"
    );
    assert_eq!(mode(&file), 0o640);
}

#[test]
fn every_address_reaches_its_gateway_and_one_default_route_of_a_family_comes_first() {
    let interface = |mac: u8, addresses: &[&str]| {
        json!({
            "mac": format!("52:54:00:12:34:{mac}"),
            "bridge": "br0",
            "vlan": null,
            "addresses": addresses,
        })
    };
    let node = Node::with_interfaces(json!([
        interface(56, &["2001:db8:1::4", "203.0.113.21"]),
        interface(57, &["10.0.0.4", "10.0.0.5", "2001:db8:2::4"]),
        interface(58, &[]),
    ]));
    let mut args = args(None);
    args["sources"]["addresses"] = json!([
        address("10.0.0.5", 24, Some("10.0.0.1"), &[]),
        address("10.0.0.4", 24, Some("10.0.0.1"), &[]),
        address("203.0.113.21", 32, Some("198.51.100.1"), &[]),
        address("2001:db8:2::4", 64, None, &[]),
        address("2001:db8:1::4", 128, Some("2001:db8:9::1"), &[]),
    ]);
    node.write(args).unwrap();
    let network = node.network();
    let ethernets = &network["ethernets"];
    assert_eq!(
        ethernets["eth0"]["match"]["macaddress"],
        "52:54:00:12:34:56"
    );
    assert_eq!(
        [&ethernets["eth0"]["routes"], &ethernets["eth1"]["routes"]],
        [
            &json!([
                { "to": "0.0.0.0/0", "via": "198.51.100.1", "on-link": true, "metric": 100 },
                { "to": "::/0", "via": "2001:db8:9::1", "on-link": true },
            ]),
            &json!([{ "to": "0.0.0.0/0", "via": "10.0.0.1", "metric": 200 }]),
        ]
    );
    assert_eq!(
        ethernets["eth1"]["addresses"],
        json!(["10.0.0.4/24", "10.0.0.5/24", "2001:db8:2::4/64"])
    );
    assert_eq!(
        ethernets["eth2"],
        json!({
            "match": { "macaddress": "52:54:00:12:34:58" },
            "set-name": "eth2",
            "dhcp4": false,
            "dhcp6": false,
            "accept-ra": false,
        })
    );
}

#[test]
fn what_breaks_a_rule_is_refused_by_the_name_of_the_field_and_the_value_is_nowhere() {
    let node = Node::new();
    let key = |key: String| ("/sources/secrets/keys/0", json!(key), "secrets.keys");
    let password = |hash: String| {
        (
            "/sources/secrets/password/hash",
            json!(hash),
            "secrets.password",
        )
    };
    let blob = KEY.split(' ').nth(1).unwrap();
    let hostname = |name: &str| ("/sources/hostname", json!(name), "hostname");
    let gateway = |gateway: &str| ("/sources/addresses/0/gateway", json!(gateway), "gateway");
    let resolver = |ip: &str| ("/sources/addresses/0/resolvers/0", json!(ip), "resolvers");
    let user_data = |text: String| ("/sources/secrets/userData", json!(text), "secrets.userData");
    let other = address("192.0.2.11", 24, None, &[]);
    let twice = address("192.0.2.10", 24, None, &[]);
    let six = address("2001:db8::10", 64, None, &[]);
    let addresses = |given: Value| ("/sources/addresses", given, "addresses");
    for (field, value, named) in [
        hostname(""),
        hostname("web\nssh_pwauth: true"),
        hostname("web: x"),
        hostname("\"web\""),
        hostname("web\u{2028}x"),
        hostname("-web"),
        hostname("web..x"),
        hostname(&"a".repeat(64)),
        hostname(&("a".repeat(60) + ".aaaa")),
        key(format!("{KEY}\n- ssh-rsa AAAA")),
        key(format!("{KEY}\u{2028}")),
        key(format!("{KEY}\u{85}x")),
        key(format!("command=\"sh\" {KEY}")),
        key(KEY.replacen(blob, &blob[..blob.len() - 4], 1)),
        key(KEY.replacen("ssh-ed25519", "ssh-rsa", 1)),
        key("ssh-ed25519".to_owned()),
        key(format!("{KEY}{}", "x".repeat(4096))),
        password("alice-plain".to_owned()),
        password(format!("{}\n", hash())),
        password(hash().replacen("$6$", "$1$", 1)),
        password(hash().replacen("$6$", "$6$rounds=x$", 1)),
        password(hash().replacen("saltsalt", "salt:salt", 1)),
        user_data("#!/bin/sh\necho nginx\n".to_owned()),
        user_data(format!("#cloud-config\n{}", "x".repeat(64 * 1024))),
        gateway("192.0.2.10"),
        gateway("fe80::1"),
        gateway("0.0.0.0"),
        gateway("224.0.0.1"),
        resolver("fe80::53"),
        resolver("127.0.0.53"),
        (
            "/sources/addresses/0/resolvers",
            json!(vec!["198.51.100.53"; 9]),
            "resolvers",
        ),
        (
            "/sources/secrets/keys",
            json!(vec![KEY; 65]),
            "secrets.keys",
        ),
        ("/sources/addresses/0/prefix", json!(0), "prefix"),
        ("/sources/addresses/0/prefix", json!(33), "prefix"),
        ("/sources/addresses/1/prefix", json!(129), "prefix"),
        addresses(json!([twice])),
        addresses(json!([twice, six, other])),
        addresses(json!([twice, twice, six])),
        addresses(json!([other, six])),
        ("/sealed", json!(true), "secrets"),
        ("/sources/secrets", json!(null), "secrets"),
    ] {
        let mut args = args(Some(secrets()));
        *args.pointer_mut(field).expect(field) = value.clone();
        let error = node.write(args).unwrap_err();
        assert_eq!(error.key(), "host.error.args", "{field}: {value}");
        assert!(error.detail().contains(named), "{field}: {error}");
        let told = error.to_string();
        let value = value.as_str().filter(|value| value.len() > 1);
        assert!(value.is_none_or(|value| !told.contains(value)), "{told}");
        assert!(
            SECRETS.iter().all(|secret| !told.contains(secret)),
            "{told}"
        );
    }
    assert_eq!(node.holds_a_secret(), None);
    assert!(!node.file().exists());
    let args: SeedWriteArgs = serde_json::from_value(args(Some(secrets()))).unwrap();
    let shown = format!("{args:?}");
    assert!(
        SECRETS.iter().all(|secret| !shown.contains(secret)),
        "{shown}"
    );
}

#[test]
fn a_rounds_field_and_a_key_without_a_comment_are_taken_and_secrets_may_be_empty() {
    let node = Node::new();
    let bare = KEY.rsplit_once(" alice").unwrap().0;
    for secrets in [
        json!({ "keys": [bare], "password": {
            "hash": hash().replacen("$6$", "$6$rounds=656000$", 1), "ssh": false,
        } }),
        json!({ "keys": [], "userData": "#cloud-config\r\n{}" }),
        json!({ "keys": [] }),
    ] {
        node.write(args(Some(secrets))).unwrap();
    }
    assert_eq!(node.documents()[2], "#cloud-config\n{}\n");
}

#[test]
fn a_sealed_seed_keeps_the_instance_and_the_network_and_holds_no_secret() {
    let node = Node::new();
    node.write(args(Some(secrets()))).unwrap();
    let [_, network, _] = node.documents();
    let mut before = Vec::new();
    let whole = fs::read(node.file()).unwrap();
    let text = String::from_utf8_lossy(&whole);
    assert!([0, 3, 4].iter().all(|at| text.contains(SECRETS[*at])));
    let mut held = File::open(node.file()).unwrap();
    node.write(args(None)).unwrap();
    assert_eq!(node.holds_a_secret(), None);
    let [meta, sealed, user] = node.documents();
    assert_eq!(
        serde_json::from_str::<Value>(&meta).unwrap(),
        json!({ "instance-id": INSTANCE, "local-hostname": "web-01.acme.example" })
    );
    assert_eq!(sealed, network);
    assert_eq!(user, SEALED);
    held.read_to_end(&mut before).unwrap();
    assert!(
        before == whole,
        "a reader of the seed keeps the one it opened"
    );
}

#[test]
fn a_power_cut_at_any_step_leaves_a_whole_seed_and_a_sealed_one_is_alone_after_the_repeat() {
    for steps in 0.. {
        let node = Node::new();
        let first = args(Some(secrets()));
        power::cut_after(steps);
        drop(node.write(first.clone()));
        let (cut_first, _) = power::restored();
        node.write(first).unwrap();
        let open = fs::read(node.file()).unwrap();
        let temporary = node.file().with_file_name(".seed.iso.tmp");
        fs::write(&temporary, &open[..open.len() / 2]).unwrap();

        let seal = args(None);
        power::cut_after(steps);
        let sealed = node.write(seal.clone());
        let (cut, _) = power::restored();
        assert!(sealed.is_ok() || cut, "{steps}");
        assert!(
            sealed.is_err() || node.holds_a_secret().is_none(),
            "{steps}"
        );
        let left = fs::read(node.file()).unwrap();
        assert!(left == open || node.documents()[2] == SEALED);
        node.write(seal).unwrap();
        assert_eq!(node.holds_a_secret(), None, "{steps}");
        let folder = node.file().parent().unwrap().to_owned();
        assert_eq!(fs::read_dir(folder).unwrap().count(), 1, "{steps}");
        if !cut && !cut_first {
            assert!(steps > 20, "{steps}");
            break;
        }
    }
}

#[test]
fn a_seed_is_written_for_the_current_epoch_alone_and_once_a_number() {
    let node = Node::new();
    for epoch in [9, 11] {
        let mut args = args(Some(secrets()));
        args["epoch"] = json!(epoch);
        let error = node.write(args).unwrap_err();
        assert_eq!(error.key(), "vm.machine.error.epoch");
    }
    let mut missing = args(Some(secrets()));
    missing["machine"] = json!(INSTANCE);
    assert_eq!(
        node.write(missing).unwrap_err().key(),
        "host.error.not_found"
    );
    assert_eq!(node.holds_a_secret(), None);

    let first = args(Some(secrets()));
    node.write(first.clone()).unwrap();
    node.write(args(None)).unwrap();
    node.write(first.clone()).unwrap();
    assert_eq!(node.holds_a_secret(), None);
    let mut other = first;
    other["sources"]["secrets"]["password"]["ssh"] = json!(false);
    assert_eq!(node.write(other).unwrap_err().key(), "host.error.exists");
}

#[test]
fn a_seed_goes_into_the_folder_of_the_machine_and_never_through_a_link_or_past_the_policy() {
    let node = Node::new();
    let refused = |case: &str, key: &str| {
        let error = node.write(args(Some(secrets()))).expect_err(case);
        assert_eq!(error.key(), key, "{case}");
        let path = node.0.path("");
        assert!(!error.detail().contains(path.to_str().unwrap()), "{error}");
        assert_eq!(node.holds_a_secret(), None, "{case}");
    };
    let elsewhere = node.0.path("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let storage = node.0.path("local");
    let machines = storage.join("machines");
    let [folder, set] = [node.folder(), node.set()];
    fs::remove_dir(&set).unwrap();
    refused("a machine without a disk", "host.error.not_found");
    fs::remove_dir_all(&folder).unwrap();
    refused("a machine without a folder", "host.error.not_found");
    assert!(!folder.exists());
    let volume = node.0.path("volume");
    fs::rename(&storage, &volume).unwrap();
    refused("no storage", "host.error.io");
    symlink(&volume, &storage).unwrap();
    refused("a link", "host.error.io");
    fs::remove_file(&storage).unwrap();
    new_directory(&storage);
    refused("a storage that is not mounted", "host.error.io");
    fs::remove_dir(&storage).unwrap();
    fs::rename(&volume, &storage).unwrap();
    fs::remove_dir(&machines).unwrap();
    for level in [&machines, &folder, &set] {
        symlink(&elsewhere, level).unwrap();
        refused("a link", "host.error.io");
        fs::remove_file(level).unwrap();
        new_directory(level);
    }
    for level in [&storage, &machines, &folder, &set] {
        fs::set_permissions(level, Permissions::from_mode(0o777)).unwrap();
        refused("a directory everyone may write", "host.error.io");
        fs::set_permissions(level, Permissions::from_mode(0o711)).unwrap();
    }

    fs::write(elsewhere.join("file"), "kept").unwrap();
    symlink(elsewhere.join("file"), set.join("seed.iso")).unwrap();
    node.write(args(Some(secrets()))).unwrap();
    assert!(!node.file().is_symlink());
    assert_eq!(fs::read(elsewhere.join("file")).unwrap(), b"kept");

    let narrow = node.0.scope_of(&[]);
    let error = node.run(&narrow, SEED_WRITE, args(None)).unwrap_err();
    assert_eq!(error.key(), "host.error.policy");
    let mut bare = spec();
    bare["disks"] = json!([]);
    let node = Node::with(bare);
    let error = node.write(args(None)).unwrap_err();
    assert_eq!(error.key(), "host.error.not_found");
    node.forget(Id::generate()).unwrap();
}

#[test]
fn a_machine_forgotten_at_any_step_of_its_making_takes_its_seed_along_before_its_record() {
    for steps in 0.. {
        let node = Node::new();
        node.write(args(Some(secrets()))).unwrap();
        fs::copy(node.file(), node.file().with_file_name(".seed.iso.tmp")).unwrap();
        let number = Id::generate();
        power::cut_after(steps);
        let forgotten = node.forget(number);
        let (cut, _) = power::restored();
        assert!(forgotten.is_ok() || cut, "{steps}");
        let folder = node.folder();
        assert!(node.known() || !folder.exists(), "{steps}");
        node.forget(number).unwrap();
        assert!(!node.known() && !folder.exists(), "{steps}");
        if !cut {
            assert!(steps > 20, "{steps}");
            break;
        }
    }
}

#[test]
fn a_machine_stays_known_while_its_seed_cannot_be_removed_and_goes_without_one() {
    let node = Node::new();
    let folder = node.file().parent().unwrap().to_owned();
    node.write(args(Some(secrets()))).unwrap();
    let number = Id::generate();
    fs::set_permissions(&folder, Permissions::from_mode(0o777)).unwrap();
    assert_eq!(node.forget(number).unwrap_err().key(), "host.error.io");
    fs::set_permissions(&folder, Permissions::from_mode(0o711)).unwrap();
    let [storage, volume] = ["local", "volume"].map(|name| node.0.path(name));
    fs::rename(&storage, &volume).unwrap();
    new_directory(&storage);
    assert_eq!(node.forget(number).unwrap_err().key(), "host.error.io");
    assert!(node.known());
    fs::remove_dir(&storage).unwrap();
    fs::rename(&volume, &storage).unwrap();
    node.forget(number).unwrap();
    assert!(!node.known());
    assert_eq!(node.holds_a_secret(), None);

    for level in ["", MACHINE, &format!("{MACHINE}/{MACHINE}")] {
        let node = Node::new();
        fs::remove_dir_all(node.0.path("local/machines").join(level)).unwrap();
        node.forget(Id::generate()).unwrap();
        assert!(!node.known());
    }
}
