use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::serde::de::DeserializeOwned;
use keel::setup::{Asked, Setup};
use rustix::io::{FdFlags, fcntl_setfd, ioctl_fionbio};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketType, connect, socket};

use crate::PRODUCT;
use crate::keys::{KEYS_MAX, Key, Keys, NAME_MAX, Name, SELECTOR_MAX, under};
use crate::seal::Seal;
use crate::sending::{LIMITED, LMTP, Limited, PER_HOUR_MAX, limited, try_the_queue_again};
use crate::wiring::{Doubt, MILTER, OWN_FILTER, Reason, UNIT, Wiring};

pub(crate) const KEY_MAKE: &str = "hosting.mail.key.make";
pub(crate) const KEY_PLACE: &str = "hosting.mail.key.place";
pub(crate) const KEY_REMOVE: &str = "hosting.mail.key.remove";
pub(crate) const SIGN_SET: &str = "hosting.mail.sign.set";
pub(crate) const SIGN_STATE: &str = "hosting.mail.sign.state";
pub(crate) const QUEUE_RETRY: &str = "hosting.mail.queue.retry";
pub(crate) const ERROR_ARGS: &str = "host.error.args";
pub(crate) const ERROR_IO: &str = "host.error.io";
pub(crate) const ERROR_NOT_FOUND: &str = "host.error.not_found";
pub(crate) const ERROR_POLICY: &str = "host.error.policy";
pub(crate) const ERROR_UNSUPPORTED: &str = "host.error.unsupported";

const CLASS: &str = "mail_signing";
const TABLE: &str = "signers";
const LIMITS: &str = "limits";
const BOX: &str = "box";
pub(crate) const ENTRIES_MAX: usize = KEYS_MAX;
pub(crate) const UIDS_MAX: usize = 1_000;
pub(crate) const ROWS_MAX: usize = 100_000;
const ROW_MAX: usize = "4294967295:".len() + NAME_MAX + " ".len() + SELECTOR_MAX + "\n".len();
const TABLE_MAX: u64 = ((ROWS_MAX + ENTRIES_MAX) * ROW_MAX) as u64;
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
    pub(crate) domain: String,
    pub(crate) selector: String,
    pub(crate) uids: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
pub(crate) struct Signers {
    pub(crate) signers: Vec<Signer>,
    pub(crate) hourly_limit: u32,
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
    pub(crate) skipped: Vec<KeyName>,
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
pub(crate) struct Retried {
    pub(crate) retried: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
pub(crate) struct State {
    pub(crate) running: bool,
    pub(crate) listening: bool,
    pub(crate) hostname: Option<String>,
    pub(crate) keys: Vec<HeldKey>,
    pub(crate) limited: Vec<Limited>,
    pub(crate) doubt: Option<Doubt>,
}

type Rows = BTreeMap<String, (Name, BTreeSet<u32>)>;

impl KeyName {
    fn of(name: &Name) -> Self {
        Self {
            domain: name.domain().to_owned(),
            selector: name.selector().to_owned(),
        }
    }
}

struct Server {
    base: PathBuf,
}

pub(crate) fn all() -> Vec<AgentOp> {
    let state = |scope: &dyn AgentScope, _: Nothing| Server::at(scope.system_root()).state();
    let retry = |scope: &dyn AgentScope, _: Nothing| Server::at(scope.system_root()).retry();
    vec![
        change(KEY_MAKE, Server::make),
        change(KEY_PLACE, Server::place),
        change(KEY_REMOVE, Server::remove),
        change(SIGN_SET, Server::set),
        AgentOp::read::<Nothing, State>(SIGN_STATE, state).policy(CLASS),
        AgentOp::read::<Nothing, Retried>(QUEUE_RETRY, retry).policy(CLASS),
    ]
}

pub(crate) fn leaving() -> AgentLeaving {
    AgentLeaving::new(PRODUCT, |scope, account| {
        Server::at(scope.system_root()).forget(account)
    })
    .policy(CLASS)
    .without_section(|account| Server::at("/").forget(account))
}

fn change<A, R>(name: &str, act: fn(&Server, A) -> Result<R, AgentOpError>) -> AgentOp
where
    A: DeserializeOwned + JsonSchema + 'static,
    R: Serialize + JsonSchema + 'static,
{
    let run = move |scope: &dyn AgentScope, args: A| act(&Server::at(scope.system_root()), args);
    AgentOp::new::<A, R>(name, run).policy(CLASS)
}

impl Server {
    fn at(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    fn make(&self, args: KeyName) -> Result<Made, AgentOpError> {
        let name = Name::of(&args.domain, &args.selector)?;
        let keys = Keys::open(&self.base)?;
        keys.takes(&name)?;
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
        keys.takes(&name)?;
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
        let hourly = args.hourly_limit;
        if !(1..=PER_HOUR_MAX).contains(&hourly) {
            return Err(AgentOpError::new(
                ERROR_ARGS,
                format!("the limit of an hour is not 1 to {PER_HOUR_MAX} recipients"),
            ));
        }
        let keys = Keys::open(&self.base);
        let (doubt, is_wired) = match self.asking(Wiring::read) {
            Ok(wiring) => (self.doubt(&wiring), wiring.has_our_service()),
            Err(fault) => (Some(Doubt::unread(&fault)), true),
        };
        let is_beside = !is_wired
            && doubt
                .as_ref()
                .is_some_and(|doubt| doubt.reason == Reason::OwnFilter);
        let keys = match keys {
            Err(error) if is_beside && error.key() == ERROR_NOT_FOUND => {
                let rows = rows_of(args.signers)?;
                let skipped = rows.values().map(|(name, _)| KeyName::of(name)).collect();
                return Ok(Written { skipped, doubt });
            }
            keys => keys?,
        };
        if let Some(Doubt { reason, detail }) = &doubt
            && keys.empty(TABLE)?
        {
            tracing::warn!(?reason, ?detail, "no mail is signed any more");
        }
        let limits = keys.put(LIMITS, format!("hour {hourly}\n").as_bytes());
        let written = rows_of(args.signers).and_then(|rows| write(&keys, &rows, doubt.is_none()));
        match written {
            Ok(skipped) => limits.map(|_| Written { skipped, doubt }),
            Err(fault) => Err(unsigned(&keys, fault)),
        }
    }

    fn forget(&self, account: &AgentAccount) -> Result<(), AgentOpError> {
        let Some(uid) = account.uid() else {
            return Ok(());
        };
        match Keys::open(&self.base) {
            Err(error) if error.key() == ERROR_NOT_FOUND => Ok(()),
            keys => without(&keys?, uid),
        }
    }

    fn doubt(&self, wiring: &Wiring) -> Option<Doubt> {
        let doubt = wiring.doubt()?;
        let is_bare = doubt.reason == Reason::NotWired && !wiring.has_our_service();
        Some(if is_bare && self.is_marked() {
            Doubt::marked()
        } else {
            doubt
        })
    }

    fn is_marked(&self) -> bool {
        match under(&self.base, OWN_FILTER).symlink_metadata() {
            Ok(found) => found.is_file(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => {
                tracing::warn!(path = OWN_FILTER, error = %error, "the mark of a filter of the server is not read, so it does not count");
                false
            }
        }
    }

    fn state(&self) -> Result<State, AgentOpError> {
        let (hostname, doubt) = match self.asking(Wiring::read) {
            Ok(wiring) => (Some(wiring.host_name()), self.doubt(&wiring)),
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
            limited: limited(&under(&self.base, LIMITED)),
            doubt,
        })
    }

    fn retry(&self) -> Result<Retried, AgentOpError> {
        let lmtp = under(&self.base, LMTP);
        let retried = self.asking(|setup| try_the_queue_again(setup, || listens(&lmtp)));
        let retried = retried.map_err(|fault| AgentOpError::new(ERROR_IO, fault.to_string()))?;
        Ok(Retried { retried })
    }

    fn held(&self) -> Result<Vec<HeldKey>, AgentOpError> {
        let keys = match Keys::open(&self.base) {
            Err(error) if error.key() == ERROR_NOT_FOUND => return Ok(Vec::new()),
            keys => keys?,
        };
        let names = keys.names()?;
        Ok(names
            .into_iter()
            .filter_map(|name| held(&keys, &name))
            .collect())
    }

    fn asking<T>(&self, ask: impl FnOnce(&Setup<'_>) -> T) -> T {
        let check = Asked {
            check: true,
            ..Asked::default()
        };
        ask(&Setup::new(&self.base, check, &mut |_: &str| {}))
    }
}

fn held(keys: &Keys, name: &Name) -> Option<HeldKey> {
    let public = match keys.key(name) {
        Ok(None) => return None,
        Ok(Some(key)) => key.public(),
        Err(error) => Err(error),
    };
    let public_key = public.map_err(|error| {
        tracing::warn!("the public half of a key is not told: {}", error.detail());
    });
    Some(HeldKey {
        domain: name.domain().to_owned(),
        selector: name.selector().to_owned(),
        public_key: public_key.ok(),
    })
}

fn rows_of(signers: Vec<Signer>) -> Result<Rows, AgentOpError> {
    let refused = |why: String| Err(AgentOpError::new(ERROR_ARGS, why));
    if signers.len() > ENTRIES_MAX {
        return refused(format!("the table is over {ENTRIES_MAX} domains"));
    }
    let named: usize = signers.iter().map(|signer| signer.uids.len()).sum();
    if named > ROWS_MAX {
        return refused(format!("the table is over {ROWS_MAX} rows"));
    }
    let mut rows = Rows::new();
    for Signer {
        domain,
        selector,
        uids,
    } in signers
    {
        if uids.len() > UIDS_MAX {
            return refused(format!("one domain has over {UIDS_MAX} users"));
        }
        let mut users = BTreeSet::new();
        for uid in uids {
            if uid != 0 && (uid < FIRST_PERSON || NOBODIES.contains(&uid)) {
                return refused(format!(
                    "the user {uid} is neither root nor one that owns a site"
                ));
            }
            if !users.insert(uid) {
                return refused(format!("the user {uid} is named twice for one domain"));
            }
        }
        let name = Name::of(&domain, &selector)?;
        if rows.insert(domain, (name, users)).is_some() {
            return refused("one domain is named twice".to_owned());
        }
    }
    Ok(rows)
}

fn write(keys: &Keys, rows: &Rows, is_safe: bool) -> Result<Vec<KeyName>, AgentOpError> {
    let (mut table, mut skipped) = (String::new(), Vec::new());
    for (domain, (name, uids)) in rows {
        if keys.has(name) {
            let selector = name.selector();
            for uid in uids {
                table.push_str(&format!("{uid}:{domain} {selector}\n"));
            }
            table.push_str(&format!("{BOX}:{domain} {selector}\n"));
        } else {
            skipped.push(KeyName::of(name));
        }
    }
    if is_safe {
        keys.put(TABLE, table.as_bytes())?;
    }
    Ok(skipped)
}

fn without(keys: &Keys, uid: u32) -> Result<(), AgentOpError> {
    let written = match keys.text(TABLE, TABLE_MAX) {
        Ok(None) => return Ok(()),
        Ok(Some(table)) => {
            let is_kept = |row: &&str| stays_without(row, uid);
            let kept: String = table.split_inclusive('\n').filter(is_kept).collect();
            if kept == table {
                return Ok(());
            }
            keys.put(TABLE, kept.as_bytes()).map(drop)
        }
        Err(fault) => Err(fault),
    };
    let Err(fault) = written else {
        return Ok(());
    };
    keys.empty(TABLE).map_err(|stuck| {
        AgentOpError::new(
            ERROR_IO,
            format!(
                "{}; the table stays in force and may name the user {uid}: {}",
                fault.detail(),
                stuck.detail()
            ),
        )
    })?;
    let why = fault.detail();
    tracing::warn!("no mail is signed until the panel writes the table: {why}");
    Ok(())
}

fn stays_without(row: &str, uid: u32) -> bool {
    let named = row.strip_suffix('\n').and_then(|row| row.split_once(':'));
    let Some((holder, (domain, selector))) =
        named.and_then(|(holder, name)| Some((holder, name.split_once(' ')?)))
    else {
        return false;
    };
    let is_another = |user: u32| user != uid && user.to_string() == holder;
    Name::of(domain, selector).is_ok() && (holder == BOX || holder.parse().is_ok_and(is_another))
}

fn unsigned(keys: &Keys, fault: AgentOpError) -> AgentOpError {
    match keys.empty(TABLE) {
        Ok(was_filled) => {
            if was_filled {
                let why = fault.detail();
                tracing::warn!("no mail is signed until the table is written: {why}");
            }
            fault
        }
        Err(stuck) => AgentOpError::new(
            ERROR_IO,
            format!(
                "{}; the table of before stays in force: {}",
                fault.detail(),
                stuck.detail()
            ),
        ),
    }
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
    use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

    use keel::sdk::serde_json;
    use tempfile::TempDir;

    use super::*;
    use crate::sending::PER_HOUR;
    use crate::wiring::tests::{MAIN, SERVICES};
    use crate::wiring::{KEYS, SEAL};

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

    #[derive(Clone, Default)]
    struct Journal(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Journal {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn journal(work: impl FnOnce()) -> String {
        let journal = Journal::default();
        let writer = journal.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, work);
        let bytes = journal.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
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

    fn signer(domain: &str, selector: &str, uids: &[u32]) -> Signer {
        Signer {
            domain: domain.to_owned(),
            selector: selector.to_owned(),
            uids: uids.to_vec(),
        }
    }

    fn signers(signers: &[Signer]) -> Signers {
        Signers {
            signers: signers.to_vec(),
            hourly_limit: PER_HOUR,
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
        let written = server.set(signers(&[signer("alpha.test", "one", &[0])]));
        assert_eq!(written.unwrap().skipped, [named("alpha.test", "one")]);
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
    fn the_table_names_every_user_of_a_domain_that_has_a_key() {
        let room = Room::new();
        let server = room.server();
        room.hold("alpha.test", "one");
        room.hold("beta.test", "two");
        let rows = [
            signer("beta.test", "two", &[1001]),
            signer("alpha.test", "one", &[1000, 0]),
            signer("gamma.test", "one", &[0, 1000]),
        ];
        let written = server.set(signers(&rows)).unwrap();
        assert_eq!(written.skipped, [named("gamma.test", "one")]);
        assert_eq!(written.doubt, None);
        let table = "0:alpha.test one\n1000:alpha.test one\nbox:alpha.test one\n1001:beta.test two\nbox:beta.test two\n";
        assert_eq!(room.table(), table);
        let meta = fs::metadata(room.key(TABLE)).unwrap();
        assert_eq!(meta.mode() & 0o7777, 0o640);
        server.set(signers(&rows)).unwrap();
        assert_eq!(fs::metadata(room.key(TABLE)).unwrap().ino(), meta.ino());
        server.set(signers(&[])).unwrap();
        assert_eq!(room.table(), "");
    }

    #[test]
    fn the_limit_of_an_hour_is_written_also_when_nobody_signs() {
        let room = Room::new();
        let server = room.server();
        let asked = |hourly_limit| Signers {
            hourly_limit,
            ..signers(&[])
        };
        for limit in [1, PER_HOUR_MAX] {
            server.set(asked(limit)).unwrap();
            let limits = fs::read_to_string(room.key(LIMITS)).unwrap();
            assert_eq!(limits, format!("hour {limit}\n"));
        }
        for limit in [0, PER_HOUR_MAX + 1] {
            assert_eq!(key_of(server.set(asked(limit))), ERROR_ARGS);
        }
        let mode = fs::metadata(room.key(LIMITS)).unwrap().mode();
        assert_eq!(mode & 0o7777, 0o640);
    }

    #[test]
    fn the_queue_is_tried_again_once_dovecot_takes_letters() {
        let room = Room::new();
        let queue = "#!/bin/sh\necho \"$*\" >>\"${0%/usr/sbin/*}/queue\"\n";
        room.write("usr/sbin/postqueue", queue, 0o755);
        let lmtp = room.path(LMTP);
        fs::create_dir_all(lmtp.parent().unwrap()).unwrap();
        let listening = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            UnixListener::bind(lmtp).unwrap()
        });
        assert_eq!(room.server().retry().unwrap(), Retried { retried: true });
        drop(listening.join().unwrap());
        assert_eq!(fs::read_to_string(room.path("queue")).unwrap(), "-f\n");
    }

    #[test]
    fn a_table_that_is_refused_leaves_nobody_in_the_one_of_before() {
        let room = Room::new();
        let server = room.server();
        room.hold("alpha.test", "one");
        let good = signers(&[signer("alpha.test", "one", &[1000])]);
        let users: Vec<u32> = (1000..).take(UIDS_MAX + 1).collect();
        let entries = |count: usize, uids: &[u32]| -> Vec<Signer> {
            let entry = |at| signer(&format!("d{at}.test"), "one", uids);
            (0..count).map(entry).collect()
        };
        let system = [1, 999, 65534, 65535].map(|uid| vec![signer("a.test", "one", &[uid])]);
        for rows in system.into_iter().chain([
            vec![signer("a.test", "one", &[1000, 1000])],
            vec![signer("a.test", "one", &[0]), signer("a.test", "two", &[])],
            vec![signer("a.test\n0:b.test", "one", &[1000])],
            vec![signer("a.test", "one", &users)],
            entries(ENTRIES_MAX + 1, &[]),
            entries(ROWS_MAX / UIDS_MAX + 1, &users[1..]),
        ]) {
            server.set(good.clone()).unwrap();
            assert_eq!(room.table(), "1000:alpha.test one\nbox:alpha.test one\n");
            let refused = server.set(signers(&rows));
            assert_eq!(key_of(refused), ERROR_ARGS, "{:?}", rows[0]);
            assert_eq!(room.table(), "");
        }
        let most = signers(&entries(ROWS_MAX / UIDS_MAX, &users[1..]));
        assert_eq!(rows_of(most.signers).unwrap().len(), ROWS_MAX / UIDS_MAX);
    }

    #[test]
    fn a_table_that_cannot_be_replaced_is_emptied_where_it_stands() {
        let room = Room::new();
        let server = room.server();
        room.hold("alpha.test", "one");
        let rows = |uids: &[u32]| signers(&[signer("alpha.test", "one", uids)]);
        server.set(rows(&[0, 1000])).unwrap();
        let table = room.key(TABLE);
        let before = fs::metadata(&table).unwrap().ino();
        fs::create_dir(room.key(".new")).unwrap();
        assert_eq!(key_of(server.set(rows(&[0]))), ERROR_IO);
        assert_eq!(room.table(), "");
        assert_eq!(fs::metadata(&table).unwrap().ino(), before);
        fs::remove_dir(room.key(".new")).unwrap();
        server.set(rows(&[0])).unwrap();
        assert_eq!(room.table(), "0:alpha.test one\nbox:alpha.test one\n");
    }

    fn leaves(room: &Room, account: &AgentAccount) {
        assert_eq!(room.server().forget(account), Ok(()), "{account:?}");
    }

    #[test]
    fn the_rows_of_a_uid_go_with_its_account_and_before_the_next_one_gets_it() {
        let room = Room::new();
        let server = room.server();
        room.hold("alpha.test", "one");
        room.hold("beta.test", "one");
        let rows = [
            signer("alpha.test", "one", &[0, 1000, 10000]),
            signer("beta.test", "one", &[0, 1000, 1001]),
        ];
        let without_it = "0:alpha.test one\n10000:alpha.test one\nbox:alpha.test one\n0:beta.test one\n1001:beta.test one\nbox:beta.test one\n";
        for account in [
            AgentAccount::new("site-a", 1000, "/var/www/site-a"),
            AgentAccount::upcoming("site-b", 1000),
        ] {
            server.set(signers(&rows)).unwrap();
            let before = room.table();
            leaves(&room, &AgentAccount::absent("site-a"));
            leaves(&room, &AgentAccount::upcoming("site-c", 1002));
            assert_eq!(room.table(), before);
            leaves(&room, &account);
            assert_eq!(room.table(), without_it);
            let written = fs::metadata(room.key(TABLE)).unwrap();
            assert_eq!(written.mode() & 0o7777, 0o640);
            leaves(&room, &account);
            assert_eq!(fs::metadata(room.key(TABLE)).unwrap().ino(), written.ino());
        }
        fs::remove_file(room.key(TABLE)).unwrap();
        leaves(&room, &AgentAccount::upcoming("site-b", 1000));
        assert!(!room.key(TABLE).exists());
        fs::remove_dir_all(room.path(KEYS)).unwrap();
        leaves(&room, &AgentAccount::upcoming("site-b", 1000));
        assert!(!room.path(KEYS).exists());
    }

    #[test]
    fn a_table_nobody_can_vouch_for_never_names_the_next_owner_of_a_uid() {
        let room = Room::new();
        let next = AgentAccount::upcoming("site-b", 1000);
        room.hold("alpha.test", "one");
        fs::write(
            room.key(TABLE),
            "0:alpha.test one\n 1000:alpha.test one\n\"1000:alpha.test\" one\n01000:alpha.test one\n1001:alpha.test one\nbox:alpha.test one\nbox:alpha one\nboxes:alpha.test one\n1000:alpha.test one",
        )
        .unwrap();
        leaves(&room, &next);
        assert_eq!(
            room.table(),
            "0:alpha.test one\n1001:alpha.test one\nbox:alpha.test one\n"
        );

        fs::write(room.key(TABLE), b"1000:alpha.test one\n\xff\n").unwrap();
        leaves(&room, &next);
        assert_eq!(room.table(), "");
        let own = room.path("own");
        fs::write(&own, "1000:alpha.test one\n").unwrap();
        fs::remove_file(room.key(TABLE)).unwrap();
        symlink(&own, room.key(TABLE)).unwrap();
        leaves(&room, &next);
        assert_eq!(room.table(), "");
        assert_eq!(fs::read_to_string(&own).unwrap(), "1000:alpha.test one\n");

        fs::write(
            room.key(TABLE),
            "1000:alpha.test one\n1001:alpha.test one\n",
        )
        .unwrap();
        fs::create_dir(room.key(".new")).unwrap();
        leaves(&room, &next);
        assert_eq!(room.table(), "");
        fs::remove_file(room.key(TABLE)).unwrap();
        fs::create_dir(room.key(TABLE)).unwrap();
        assert_eq!(key_of(room.server().forget(&next)), ERROR_IO);
        fs::set_permissions(room.path(KEYS), Permissions::from_mode(0o770)).unwrap();
        assert_eq!(key_of(room.server().forget(&next)), ERROR_IO);
    }

    #[test]
    fn accounts_come_and_go_on_a_server_whose_policy_has_no_class_for_the_mail() {
        let leaving = leaving();
        assert_eq!((leaving.product(), leaving.class()), (PRODUCT, CLASS));
        assert!(leaving.left_without_section().is_some());
    }

    #[test]
    fn the_folder_takes_no_more_keys_than_the_state_can_name() {
        let room = Room::new();
        let server = room.server();
        room.hold("alpha.test", "one");
        let sealed_key = server.make(named("alpha.test", "one")).unwrap().sealed;
        for at in 1..KEYS_MAX {
            fs::write(room.key(&format!("d{at}.test_one.key")), "").unwrap();
        }
        assert_eq!(
            key_of(server.make(named("beta.test", "one"))),
            ERROR_UNSUPPORTED
        );
        let placed = server.place(sealed("beta.test", "one", &sealed_key));
        assert_eq!(key_of(placed), ERROR_UNSUPPORTED);
        assert!(server.make(named("alpha.test", "one")).is_ok());
        server.remove(named("d1.test", "one")).unwrap();
        assert!(server.make(named("beta.test", "one")).is_ok());

        let longest = HeldKey {
            domain: "d".repeat(253 - "._domainkey.".len() - 1),
            selector: "s".to_owned(),
            public_key: Some(SOME.public().unwrap()),
        };
        let told = serde_json::to_vec(&longest).unwrap().len() + 1;
        assert!(told * KEYS_MAX < 4 * 1024 * 1024 - 16 * 1024, "{told}");
    }

    #[test]
    fn a_doubted_wiring_empties_the_table_and_is_told_with_the_state() {
        let room = Room::new();
        let server = room.server();
        room.hold("alpha.test", "one");
        fs::write(room.key("beta.test_one.key"), "no key").unwrap();
        let rows = [signer("alpha.test", "one", &[1000])];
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
            let bad = signers(&[signer("alpha.test", "one", &[1])]);
            assert_eq!(key_of(server.set(bad)), ERROR_ARGS);
            assert_eq!(room.table(), "");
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

    #[test]
    fn what_changes_the_keys_or_the_table_holds_the_lock_of_the_host() {
        for op in all() {
            let access = match op.name() {
                SIGN_STATE | QUEUE_RETRY => AgentAccess::Read,
                _ => AgentAccess::Host,
            };
            assert_eq!(op.access(&json!({})), Ok(access), "{}", op.name());
        }
    }

    #[test]
    fn the_mark_of_the_setup_tells_a_filter_that_postfix_does_not_show() {
        let room = Room::new();
        let server = room.server();
        let nobody = || server.set(signers(&[]));
        fs::remove_dir_all(room.path(KEYS)).unwrap();
        room.write("services", "smtp/inet/syslog_name = postfix/smtpd\n", 0o644);
        assert_eq!(key_of(nobody()), ERROR_NOT_FOUND);

        room.write(OWN_FILTER.trim_start_matches('/'), "", 0o644);
        let reason = |doubt: Option<Doubt>| doubt.map(|doubt| doubt.reason);
        assert_eq!(reason(nobody().unwrap().doubt), Some(Reason::OwnFilter));
        let state = server.state().unwrap();
        assert_eq!(reason(state.doubt), Some(Reason::OwnFilter));

        let broken = SERVICES.replace("cleanup_service_name = keel-cleanup", "syslog_name = own");
        assert_ne!(broken, SERVICES);
        room.write("services", &broken, 0o644);
        let state = server.state().unwrap();
        assert_eq!(reason(state.doubt), Some(Reason::NotWired));
        assert_eq!(key_of(nobody()), ERROR_NOT_FOUND);
    }

    #[test]
    fn beside_a_filter_without_a_folder_nobody_signs_and_nothing_fails() {
        let room = Room::new();
        let server = room.server();
        fs::remove_dir_all(room.path(KEYS)).unwrap();
        fs::remove_file(room.path(SEAL)).unwrap();
        let rows = signers(&[signer("alpha.test", "one", &[0, 1000])]);
        let filtered = MAIN.replace("non_smtpd_milters =", "non_smtpd_milters = inet:a");
        let unwired = "submission/inet/syslog_name = postfix/submission\n";
        room.write("main", &filtered, 0o644);
        room.write("services", unwired, 0o644);

        let written = server.set(rows.clone()).unwrap();
        assert_eq!(written.skipped, [named("alpha.test", "one")]);
        let doubt = written.doubt.unwrap();
        assert_eq!(doubt.reason, Reason::OwnFilter);
        let state = server.state().unwrap();
        assert_eq!((state.doubt, state.keys), (Some(doubt), Vec::new()));
        let nobody = server.set(signers(&[])).unwrap();
        assert!(nobody.skipped.is_empty() && nobody.doubt.is_some());
        assert!(!room.path(KEYS).exists());
        let bad = signers(&[signer("alpha.test", "one", &[1])]);
        assert_eq!(key_of(server.set(bad)), ERROR_ARGS);
        let name = || named("alpha.test", "one");
        assert_eq!(key_of(server.make(name())), ERROR_NOT_FOUND);
        assert_eq!(key_of(server.remove(name())), ERROR_NOT_FOUND);

        let skipping = "receive_override_options = no_header_body_checks";
        let skipped = MAIN.replace("receive_override_options =", skipping);
        for (main, services) in [
            (MAIN, unwired),
            (skipped.as_str(), unwired),
            (filtered.as_str(), SERVICES),
        ] {
            room.write("main", main, 0o644);
            room.write("services", services, 0o644);
            assert_eq!(key_of(server.set(rows.clone())), ERROR_NOT_FOUND, "{main}");
        }
    }

    #[test]
    fn a_key_that_is_not_read_is_told_without_its_half_and_named_in_the_journal() {
        let room = Room::new();
        room.hold("alpha.test", "one");
        fs::write(room.key("beta.test_one.key"), "no key").unwrap();
        let said = journal(|| {
            let keys = room.server().state().unwrap().keys;
            let told = |key: &HeldKey| (key.domain.clone(), key.public_key.is_some());
            let told: Vec<_> = keys.iter().map(told).collect();
            let expected = [("alpha.test", true), ("beta.test", false)];
            assert_eq!(told, expected.map(|(domain, is)| (domain.to_owned(), is)));
        });
        assert!(said.contains("beta.test_one.key is not a key"), "{said}");
        assert!(!said.contains("alpha.test"), "{said}");
    }
}
