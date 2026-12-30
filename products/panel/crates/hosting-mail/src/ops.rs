use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::serde::de::DeserializeOwned;
use keel::setup::{Asked, Setup};
use rustix::io::{FdFlags, fcntl_setfd, ioctl_fionbio};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketType, connect, socket};

use crate::keys::{Key, Keys, Name, under};
use crate::seal::Seal;
use crate::wiring::{Doubt, MILTER, UNIT, Wiring};

const KEY_MAKE: &str = "hosting.mail.key.make";
const KEY_PLACE: &str = "hosting.mail.key.place";
const KEY_REMOVE: &str = "hosting.mail.key.remove";
const SIGN_SET: &str = "hosting.mail.sign.set";
const SIGN_STATE: &str = "hosting.mail.sign.state";
pub(crate) const ERROR_ARGS: &str = "host.error.args";
pub(crate) const ERROR_IO: &str = "host.error.io";
pub(crate) const ERROR_NOT_FOUND: &str = "host.error.not_found";
pub(crate) const ERROR_POLICY: &str = "host.error.policy";

const CLASS: &str = "mail_signing";
const SIGNING: &str = "signing";
const TABLE: &str = "signers";
const ROWS_MAX: usize = 10_000;
const FIRST_PERSON: u32 = 1000;
const NOBODIES: [u32; 2] = [65534, 65535];
const SYSTEMCTL: &str = "systemctl";
const FOR_A_QUESTION: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct KeyName {
    pub(crate) domain: String,
    pub(crate) selector: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct SealedKey {
    pub(crate) domain: String,
    pub(crate) selector: String,
    pub(crate) sealed: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Signer {
    pub(crate) uid: u32,
    pub(crate) domain: String,
    pub(crate) selector: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Signers {
    pub(crate) signers: Vec<Signer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Nothing {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Made {
    pub(crate) public_key: String,
    pub(crate) sealed: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Placed {
    pub(crate) public_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Removed {
    pub(crate) removed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct Written {
    pub(crate) skipped: Vec<Signer>,
    pub(crate) doubt: Option<Doubt>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct HeldKey {
    pub(crate) domain: String,
    pub(crate) selector: String,
    pub(crate) public_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct State {
    pub(crate) running: bool,
    pub(crate) listening: bool,
    pub(crate) hostname: Option<String>,
    pub(crate) keys: Vec<HeldKey>,
    pub(crate) doubt: Option<Doubt>,
}

type Rows = BTreeMap<(u32, String), Name>;

#[derive(Clone)]
struct Server {
    base: PathBuf,
}

pub(crate) fn all() -> Vec<AgentOp> {
    Server::at("/").ops()
}

impl Server {
    fn at(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    fn ops(&self) -> Vec<AgentOp> {
        let server = self.clone();
        let state = move |_: &dyn AgentScope, _: Nothing| server.state();
        vec![
            self.change(KEY_MAKE, Self::make),
            self.change(KEY_PLACE, Self::place),
            self.change(KEY_REMOVE, Self::remove),
            self.change(SIGN_SET, Self::set),
            AgentOp::read::<Nothing, State>(SIGN_STATE, state).policy(CLASS),
        ]
    }

    fn change<A, R>(&self, name: &str, act: fn(&Self, A) -> Result<R, AgentOpError>) -> AgentOp
    where
        A: DeserializeOwned + JsonSchema + 'static,
        R: Serialize + JsonSchema + 'static,
    {
        let server = self.clone();
        let run = move |_: &dyn AgentScope, args: A| act(&server, args);
        AgentOp::on_object::<A, R>(name, |_| SIGNING.to_owned(), run).policy(CLASS)
    }

    fn make(&self, args: KeyName) -> Result<Made, AgentOpError> {
        let name = Name::of(&args.domain, &args.selector)?;
        let keys = Keys::open(&self.base)?;
        let seal = Seal::read(&self.base)?;
        let key = match keys.key(&name)? {
            Some(key) => key,
            None => Key::fresh()?,
        };
        keys.keep(&name, &key)?;
        Ok(Made {
            public_key: key.public()?,
            sealed: seal.close(&name, key.der()?.as_bytes())?,
        })
    }

    fn place(&self, args: SealedKey) -> Result<Placed, AgentOpError> {
        let name = Name::of(&args.domain, &args.selector)?;
        let keys = Keys::open(&self.base)?;
        let secret = Seal::read(&self.base)?.open(&name, &args.sealed)?;
        let key = Key::of_der(&secret).ok_or_else(|| {
            AgentOpError::new(ERROR_POLICY, "what the sealed key holds is not an RSA key")
        })?;
        keys.keep(&name, &key)?;
        Ok(Placed {
            public_key: key.public()?,
        })
    }

    fn remove(&self, args: KeyName) -> Result<Removed, AgentOpError> {
        let name = Name::of(&args.domain, &args.selector)?;
        let removed = Keys::open(&self.base)?.remove(&name)?;
        Ok(Removed { removed })
    }

    fn set(&self, args: Signers) -> Result<Written, AgentOpError> {
        let rows = rows_of(args.signers)?;
        let keys = Keys::open(&self.base)?;
        let doubt = match self.asking(Wiring::read) {
            Ok(wiring) => wiring.doubt(),
            Err(fault) => Some(Doubt::unread(&fault)),
        };
        write(&keys, rows, doubt)
    }

    fn state(&self) -> Result<State, AgentOpError> {
        let (hostname, doubt) = match self.asking(Wiring::read) {
            Ok(wiring) => (Some(wiring.host_name()), wiring.doubt()),
            Err(fault) => (None, Some(Doubt::unread(&fault))),
        };
        let unit = self
            .asking(|setup| setup.ask(SYSTEMCTL, &["is-active", UNIT], FOR_A_QUESTION))
            .map_err(|fault| AgentOpError::new(ERROR_IO, fault.to_string()))?;
        Ok(State {
            running: unit.out.trim() == "active",
            listening: listens(&under(&self.base, MILTER.trim_start_matches("unix:"))),
            hostname,
            keys: self.held()?,
            doubt,
        })
    }

    fn held(&self) -> Result<Vec<HeldKey>, AgentOpError> {
        let keys = match Keys::open(&self.base) {
            Err(error) if error.key() == ERROR_NOT_FOUND => return Ok(Vec::new()),
            keys => keys?,
        };
        let held = |name: Name| HeldKey {
            domain: name.domain().to_owned(),
            selector: name.selector().to_owned(),
            public_key: public(&keys, &name),
        };
        Ok(keys.names()?.into_iter().map(held).collect())
    }

    fn asking<T>(&self, ask: impl FnOnce(&Setup<'_>) -> T) -> T {
        let check = Asked {
            check: true,
            ..Asked::default()
        };
        ask(&Setup::new(&self.base, check, &mut |_: &str| {}))
    }
}

fn public(keys: &Keys, name: &Name) -> Option<String> {
    keys.key(name).ok()??.public().ok()
}

fn rows_of(signers: Vec<Signer>) -> Result<Rows, AgentOpError> {
    let refused = |why: String| AgentOpError::new(ERROR_ARGS, why);
    if signers.len() > ROWS_MAX {
        return Err(refused(format!("the table is over {ROWS_MAX} rows")));
    }
    let mut rows = Rows::new();
    for Signer {
        uid,
        domain,
        selector,
    } in signers
    {
        if uid != 0 && (uid < FIRST_PERSON || NOBODIES.contains(&uid)) {
            return Err(refused(format!(
                "the user {uid} is neither root nor one that owns a site"
            )));
        }
        let name = Name::of(&domain, &selector)?;
        if rows.insert((uid, domain), name).is_some() {
            return Err(refused(format!(
                "the user {uid} has two keys for one domain"
            )));
        }
    }
    Ok(rows)
}

fn write(keys: &Keys, rows: Rows, doubt: Option<Doubt>) -> Result<Written, AgentOpError> {
    let (mut table, mut skipped) = (String::new(), Vec::new());
    for ((uid, domain), name) in rows {
        let selector = name.selector();
        if keys.has(&name) {
            table.push_str(&format!("{uid}:{domain} {selector}\n"));
        } else {
            let selector = selector.to_owned();
            skipped.push(Signer {
                uid,
                domain,
                selector,
            });
        }
    }
    if doubt.is_some() {
        table.clear();
    }
    let is_changed = keys.put(TABLE, table.as_bytes())?;
    if is_changed && let Some(Doubt { reason, detail }) = &doubt {
        tracing::warn!(?reason, ?detail, "no mail is signed any more");
    }
    Ok(Written { skipped, doubt })
}

fn listens(path: &Path) -> bool {
    let connected = SocketAddrUnix::new(path).and_then(|address| {
        let asking = socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
        fcntl_setfd(&asking, FdFlags::CLOEXEC)?;
        ioctl_fionbio(&asking, true)?;
        connect(&asking, &address)
    });
    connected.is_ok()
}

#[cfg(test)]
mod fuzz;

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;
    use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

    use keel::sdk::serde_json;
    use tempfile::TempDir;

    use super::*;
    use crate::wiring::tests::{MAIN, SERVICES};
    use crate::wiring::{KEYS, Reason, SEAL};

    const POSTCONF: &str = "#!/bin/sh
here=${0%/usr/sbin/*}
[ ! -e \"$here/deaf\" ] || exit 1
[ \"$1\" = -xP ] && cat \"$here/services\" || cat \"$here/main\"
";
    const SYSTEMCTL: &str = "#!/bin/sh\necho active\n";
    const ALPHA: &str = "alpha.test_one.key";

    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    static SOME: LazyLock<Key> = LazyLock::new(|| Key::fresh().unwrap());

    pub(super) struct Room {
        base: TempDir,
        _alone: MutexGuard<'static, ()>,
    }

    impl Room {
        pub(super) fn new() -> Self {
            let alone = ONE_AT_A_TIME.lock();
            let room = Self {
                base: tempfile::tempdir().unwrap(),
                _alone: alone.unwrap_or_else(PoisonError::into_inner),
            };
            for (file, text, mode) in [
                ("main", MAIN, 0o644),
                ("services", SERVICES, 0o644),
                ("usr/sbin/postconf", POSTCONF, 0o755),
                ("usr/bin/systemctl", SYSTEMCTL, 0o755),
                (SEAL, &"5e".repeat(32), 0o600),
            ] {
                room.write(file, text, mode);
            }
            let folder = room.path(KEYS);
            fs::create_dir_all(&folder).unwrap();
            fs::set_permissions(&folder, Permissions::from_mode(0o750)).unwrap();
            room
        }

        pub(super) fn path(&self, path: &str) -> PathBuf {
            under(self.base.path(), path)
        }

        fn key(&self, file: &str) -> PathBuf {
            self.path(KEYS).join(file)
        }

        fn write(&self, file: &str, text: &str, mode: u32) {
            let path = self.path(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
        }

        pub(super) fn server(&self) -> Server {
            Server::at(self.base.path())
        }

        pub(super) fn keys(&self) -> Keys {
            Keys::open(self.base.path()).unwrap()
        }

        pub(super) fn hold(&self, domain: &str, selector: &str) {
            let name = Name::of(domain, selector).unwrap();
            self.keys().keep(&name, &SOME).unwrap();
        }

        fn table(&self) -> String {
            fs::read_to_string(self.key(TABLE)).unwrap()
        }
    }

    fn named(domain: &str, selector: &str) -> KeyName {
        KeyName {
            domain: domain.to_owned(),
            selector: selector.to_owned(),
        }
    }

    fn sealed(domain: &str, selector: &str, sealed: &str) -> SealedKey {
        SealedKey {
            domain: domain.to_owned(),
            selector: selector.to_owned(),
            sealed: sealed.to_owned(),
        }
    }

    fn signer(uid: u32, domain: &str, selector: &str) -> Signer {
        Signer {
            uid,
            domain: domain.to_owned(),
            selector: selector.to_owned(),
        }
    }

    fn signers(signers: &[Signer]) -> Signers {
        Signers {
            signers: signers.to_vec(),
        }
    }

    fn key_of<T: std::fmt::Debug>(answer: Result<T, AgentOpError>) -> String {
        answer.unwrap_err().key().to_owned()
    }

    #[test]
    fn a_name_has_two_lowercase_labels_at_least_and_a_plain_selector() {
        let long = format!("{}.test", "a".repeat(63));
        let longest = [&long[..63]; 4].join(".");
        let most = "s".repeat(32);
        for (domain, selector) in [
            ("alpha.test", "keel20261230"),
            ("xn--80ak6aa92e.a-b.c1", "a-1"),
            (&long, &most),
        ] {
            let name = Name::of(domain, selector).unwrap();
            assert_eq!(name.file(), format!("{domain}_{selector}.key"));
        }
        let too_long = "s".repeat(33);
        for (domain, selector) in [
            ("test", "one"),
            ("Alpha.test", "one"),
            ("alpha.test.", "one"),
            ("alpha..test", "one"),
            ("-alpha.test", "one"),
            ("al_pha.test", "one"),
            ("../alpha.test", "one"),
            ("alpha.test\n0:beta.test", "one"),
            (&format!("a{long}"), "one"),
            (&longest, "one"),
            (&longest[..240], "one"),
            ("alpha.test", ""),
            ("alpha.test", "One"),
            ("alpha.test", "one-"),
            ("alpha.test", "o_e"),
            ("alpha.test", "o.e"),
            ("alpha.test", &too_long),
        ] {
            let refused = Name::of(domain, selector);
            assert_eq!(key_of(refused), ERROR_ARGS, "{domain} {selector}");
        }
    }

    #[test]
    fn a_key_is_made_once_and_comes_back_from_its_sealed_copy_alone() {
        let room = Room::new();
        let server = room.server();
        let made = server.make(named("alpha.test", "one")).unwrap();
        let file = room.key(ALPHA);
        let (meta, folder) = (
            fs::metadata(&file).unwrap(),
            fs::metadata(room.path(KEYS)).unwrap(),
        );
        assert_eq!(meta.mode() & 0o7777, 0o640);
        assert_eq!((meta.uid(), meta.gid()), (folder.uid(), folder.gid()));
        let pem = fs::read_to_string(&file).unwrap();
        assert!(pem.starts_with("-----BEGIN PRIVATE KEY-----\n"));
        let told = serde_json::to_string(&made).unwrap();
        let mut lines = pem.lines();
        assert!(!lines.any(|line| told.contains(line)), "{told}");

        fs::set_permissions(&file, Permissions::from_mode(0o644)).unwrap();
        let again = server.make(named("alpha.test", "one")).unwrap();
        assert_eq!(again.public_key, made.public_key);
        assert_ne!(again.sealed, made.sealed);
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o7777, 0o640);

        let removed = |is: bool| {
            assert_eq!(
                server.remove(named("alpha.test", "one")),
                Ok(Removed { removed: is })
            )
        };
        removed(true);
        removed(false);
        let placed = server.place(sealed("alpha.test", "one", &made.sealed));
        assert_eq!(placed.unwrap().public_key, made.public_key);
        assert_eq!(fs::read_to_string(&file).unwrap(), pem);
    }

    #[test]
    fn a_sealed_key_opens_for_its_own_name_and_server_alone() {
        let room = Room::new();
        room.hold("alpha.test", "one");
        let server = room.server();
        let good = server.make(named("alpha.test", "one")).unwrap().sealed;
        server.remove(named("alpha.test", "one")).unwrap();
        let flipped = |at: usize| {
            let mut bytes = good.clone().into_bytes();
            bytes[at] = if bytes[at] == b'A' { b'B' } else { b'A' };
            String::from_utf8(bytes).unwrap()
        };
        let refused = |domain: &str, selector: &str, text: &str| {
            let refused = server.place(sealed(domain, selector, text)).unwrap_err();
            assert_eq!(refused.key(), ERROR_POLICY, "{domain} {selector} {text}");
            assert!(room.keys().names().unwrap().is_empty());
        };
        refused("beta.test", "one", &good);
        refused("alpha.test", "two", &good);
        for text in [
            &flipped(0),
            &flipped(40),
            &good[..good.len() - 4],
            "",
            "AAAA",
            "-",
        ] {
            refused("alpha.test", "one", text);
        }
        room.write(SEAL, &"5f".repeat(32), 0o600);
        refused("alpha.test", "one", &good);
        for (text, mode) in [("5e".repeat(32), 0o640), ("5e".repeat(31), 0o600)] {
            room.write(SEAL, &text, mode);
            let unread = server.place(sealed("alpha.test", "one", &good));
            assert_eq!(key_of(unread), ERROR_IO, "{mode:o}");
        }
    }

    #[test]
    fn a_link_is_never_followed() {
        let room = Room::new();
        let server = room.server();
        room.hold("beta.test", "one");
        let own = room.path("own");
        fs::write(&own, "own").unwrap();
        for file in [ALPHA, TABLE, ".new"] {
            symlink(&own, room.key(file)).unwrap();
        }
        assert_eq!(key_of(server.make(named("alpha.test", "one"))), ERROR_IO);
        let row = signer(0, "alpha.test", "one");
        let written = server.set(signers(std::slice::from_ref(&row))).unwrap();
        assert_eq!(written.skipped, [row]);
        assert!(fs::symlink_metadata(room.key(TABLE)).unwrap().is_file());
        server.remove(named("alpha.test", "one")).unwrap();
        assert_eq!(fs::read_to_string(&own).unwrap(), "own");

        let (moved, folder) = (room.path("moved"), room.path(KEYS));
        fs::rename(&folder, &moved).unwrap();
        symlink(&moved, &folder).unwrap();
        assert_eq!(key_of(server.make(named("beta.test", "one"))), ERROR_IO);
        fs::remove_file(&folder).unwrap();
        fs::rename(&moved, &folder).unwrap();
        fs::rename(room.path(SEAL), &moved).unwrap();
        symlink(&moved, room.path(SEAL)).unwrap();
        assert_eq!(key_of(server.make(named("beta.test", "one"))), ERROR_IO);
    }

    #[test]
    fn the_table_names_every_row_that_has_a_key() {
        let room = Room::new();
        let server = room.server();
        room.hold("alpha.test", "one");
        room.hold("beta.test", "two");
        let rows = [
            signer(1001, "beta.test", "two"),
            signer(1000, "alpha.test", "one"),
            signer(1000, "beta.test", "one"),
            signer(0, "alpha.test", "one"),
        ];
        let written = server.set(signers(&rows)).unwrap();
        assert_eq!(written.skipped, [signer(1000, "beta.test", "one")]);
        assert_eq!(written.doubt, None);
        let table = "0:alpha.test one\n1000:alpha.test one\n1001:beta.test two\n";
        assert_eq!(room.table(), table);
        let meta = fs::metadata(room.key(TABLE)).unwrap();
        assert_eq!(meta.mode() & 0o7777, 0o640);
        server.set(signers(&rows)).unwrap();
        assert_eq!(fs::metadata(room.key(TABLE)).unwrap().ino(), meta.ino());

        let twice = [signer(1000, "a.test", "one"), signer(1000, "a.test", "two")];
        let many = vec![signer(1000, "a.test", "one"); ROWS_MAX + 1];
        let system = [1, 999, 65534, 65535].map(|uid| vec![signer(uid, "a.test", "one")]);
        for rows in system.into_iter().chain([
            twice.to_vec(),
            many,
            vec![signer(1000, "a.test\n0:b.test", "one")],
        ]) {
            assert_eq!(
                key_of(server.set(signers(&rows))),
                ERROR_ARGS,
                "{:?}",
                rows[0]
            );
            assert_eq!(room.table(), table);
        }
        server.set(signers(&[])).unwrap();
        assert_eq!(room.table(), "");
    }

    #[test]
    fn a_doubted_wiring_empties_the_table_and_is_told_with_the_state() {
        let room = Room::new();
        let server = room.server();
        room.hold("alpha.test", "one");
        fs::write(room.key("beta.test_one.key"), "no key").unwrap();
        let rows = [signer(1000, "alpha.test", "one")];
        let elsewhere = format!("{SERVICES}smtp/inet/cleanup_service_name = keel-cleanup\n");
        type Change<'a> = &'a dyn Fn(&Room);
        let cases: [(Reason, Change<'_>); 2] = [
            (Reason::OtherService, &|room| {
                room.write("services", &elsewhere, 0o644);
            }),
            (Reason::Unread, &|room| room.write("deaf", "", 0o644)),
        ];
        for (reason, change) in cases {
            room.write("services", SERVICES, 0o644);
            assert_eq!(server.set(signers(&rows)).unwrap().doubt, None);
            assert_ne!(room.table(), "");
            change(&room);
            let doubt = server.set(signers(&rows)).unwrap().doubt.unwrap();
            assert_eq!(doubt.reason, reason);
            assert_eq!(room.table(), "");
            assert_eq!(server.state().unwrap().doubt, Some(doubt));
        }
        fs::remove_file(room.path("deaf")).unwrap();
        room.write("services", SERVICES, 0o644);

        let state = server.state().unwrap();
        assert!(state.running && !state.listening && state.doubt.is_none());
        assert_eq!(state.hostname.as_deref(), Some("mail.example.test"));
        let held = |domain: &str, public_key| HeldKey {
            domain: domain.to_owned(),
            selector: "one".to_owned(),
            public_key,
        };
        let public = SOME.public().unwrap();
        assert_eq!(
            state.keys,
            [held("alpha.test", Some(public)), held("beta.test", None)]
        );
        let socket = room.path(MILTER.trim_start_matches("unix:"));
        fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let _listener = UnixListener::bind(&socket).unwrap();
        assert!(server.state().unwrap().listening);
        fs::remove_dir_all(room.path(KEYS)).unwrap();
        assert!(server.state().unwrap().keys.is_empty());
        assert_eq!(key_of(server.set(signers(&rows))), ERROR_NOT_FOUND);
    }
}
