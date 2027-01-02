use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::setup::{Asked, Setup};

use super::duty::Tended;
use super::keys::{Kept, Keys, Opens, is_named};
use super::people::{People, Person};
use super::roots::{Mounts, Roots};
use super::sessions::{Kill, Sessions, Whose, killed};
use super::slices::Slices;
use super::sshd::{HostKey, Login, Rules, Sshd};
use super::{
    CLASS, ERROR_ARGS, ERROR_CONFLICT, ERROR_IO, ERROR_NOT_FOUND, ERROR_POLICY, ERROR_UNAVAILABLE,
    unfit,
};
use crate::PRODUCT;
use crate::rules::{self, CLIENTS, Class, SHELL};

const PUT: &str = "hosting.access.put";
const LOOK: &str = "hosting.access.look";
const LIB: &str = "var/lib/keel-access";
const GPASSWD: &str = "gpasswd";
const PAGE: usize = 200;
const PROBLEMS_MAX: usize = 20;
const FOR_A_CALL: Duration = Duration::from_secs(5);

#[derive(Deserialize, JsonSchema)]
#[serde(
    crate = "keel::sdk::serde",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Wanted {
    account: String,
    over: Option<String>,
    closed: bool,
    shell: bool,
    keys: Vec<WantedKey>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
struct WantedKey {
    id: Id,
    key: Secret,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Put {
    fingerprint: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
#[schemars(crate = "keel::sdk::schemars")]
struct Look {
    #[serde(default)]
    after: Option<String>,
    #[serde(default)]
    account: Option<String>,
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Page {
    server: Option<SeenServer>,
    login: Option<Login>,
    accounts: Vec<Seen>,
    next: Option<String>,
    round: Option<SeenRound>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct SeenServer {
    rules: Option<Rules>,
    rules_unknown: Option<String>,
    listens: Option<Vec<String>>,
    listens_unknown: Option<String>,
    host_keys: Option<Vec<HostKey>>,
    host_keys_unknown: Option<String>,
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Seen {
    account: String,
    uid: Option<u32>,
    fingerprint: Option<String>,
    opens: Option<Opens>,
    ending: bool,
    keys: Vec<SeenKey>,
    mounted: Option<bool>,
    in_shell_group: bool,
    unknown: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct SeenKey {
    id: Id,
    fingerprint: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct SeenRound {
    seconds_ago: u64,
    problems: Vec<String>,
}

pub(super) struct Shared {
    accounts: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
    kill: Box<Kill>,
    pub(super) tended: Mutex<Option<Tended>>,
}

pub(super) struct Alone(Arc<Mutex<()>>);

#[derive(Clone)]
pub(super) struct Server {
    base: PathBuf,
    pub(super) shared: Arc<Shared>,
}

pub(super) struct Host<'a> {
    base: &'a Path,
    shared: &'a Shared,
    setup: Setup<'a>,
}

impl Alone {
    pub(super) fn held(&self) -> MutexGuard<'_, ()> {
        held(&self.0)
    }
}

impl Server {
    pub(super) fn new() -> Self {
        Self::at("/", killed)
    }

    pub(super) fn at(
        base: impl Into<PathBuf>,
        kill: impl Fn(&Path, i32) -> std::io::Result<()> + Send + Sync + 'static,
    ) -> Self {
        Self {
            base: base.into(),
            shared: Arc::new(Shared {
                accounts: Mutex::default(),
                kill: Box::new(kill),
                tended: Mutex::default(),
            }),
        }
    }

    pub(super) fn on<T>(&self, base: &Path, act: impl FnOnce(&Host<'_>) -> T) -> T {
        let check = Asked {
            check: true,
            ..Asked::default()
        };
        act(&Host {
            base,
            shared: &self.shared,
            setup: Setup::new(base, check, &mut |_: &str| {}),
        })
    }

    pub(super) fn ops(&self) -> [AgentOp; 2] {
        let (put, look) = (self.clone(), self.clone());
        [
            AgentOp::new(PUT, move |scope: &dyn AgentScope, args| {
                put.on(scope.system_root(), |host| host.put(scope, args))
            })
            .policy(CLASS),
            AgentOp::read(LOOK, move |scope: &dyn AgentScope, args| {
                look.on(scope.system_root(), |host| host.look(scope, &args))
            })
            .policy(CLASS),
        ]
    }

    pub(super) fn leaving(&self) -> AgentLeaving {
        let (left, bare) = (self.clone(), self.clone());
        AgentLeaving::new(PRODUCT, move |scope, account| {
            left.on(scope.system_root(), |host| host.leave(account))
        })
        .policy(CLASS)
        .without_section(move |account| bare.on(&bare.base, |host| host.leave(account)))
    }
}

impl<'a> Host<'a> {
    pub(super) fn people(&self) -> Result<People, AgentOpError> {
        People::read(self.base)
    }

    pub(super) fn keys(&self) -> Keys {
        Keys::at(self.base)
    }

    pub(super) fn mounts(&self) -> Result<Mounts, AgentOpError> {
        Mounts::of_the_server(self.base)
    }

    pub(super) fn roots(&self) -> Roots<'_, 'a> {
        Roots {
            base: self.base,
            setup: &self.setup,
        }
    }

    pub(super) fn slices(&self) -> Slices<'_, 'a> {
        Slices {
            base: self.base,
            setup: &self.setup,
        }
    }

    pub(super) fn sshd(&self) -> Sshd<'_, 'a> {
        Sshd {
            base: self.base,
            setup: &self.setup,
        }
    }

    pub(super) fn sessions(&self) -> Sessions<'_, 'a> {
        Sessions {
            base: self.base,
            setup: &self.setup,
            kill: &self.shared.kill,
        }
    }

    pub(super) fn alone(&self, account: &str) -> Result<Alone, AgentOpError> {
        is_named(account)?;
        let mut accounts = held(&self.shared.accounts);
        let alone = accounts.entry(account.to_owned()).or_default();
        Ok(Alone(alone.clone()))
    }

    fn put(&self, scope: &dyn AgentScope, args: Wanted) -> Result<Put, AgentOpError> {
        let class = granted(scope)?;
        let alone = self.alone(&args.account)?;
        let _alone = alone.held();
        let people = self.people()?;
        let person = owner(scope, &people, &args.account)?;
        let name = person.name.as_str();
        if args.closed || args.keys.is_empty() {
            let keeps_shell = args.shell && class.is_shell_allowed();
            self.close(&people, name, Some(person.uid), keeps_shell)?;
            self.join(&people, &person)?;
            return Ok(Put { fingerprint: None });
        }
        if args.shell && !class.is_shell_allowed() {
            return Err(AgentOpError::new(
                ERROR_POLICY,
                format!("the policy class {CLASS} refuses a shell over SSH to every account"),
            ));
        }
        let opens = match args.shell {
            true => Opens::Shell,
            false => Opens::Files,
        };
        let keys = args.keys.into_iter().map(|key| (key.id, key.key));
        let wanted =
            Kept::of(person.uid, opens, keys).map_err(|why| AgentOpError::new(ERROR_ARGS, why))?;
        let current = self.keys().read(name)?.map(|(kept, _)| kept);
        if current.as_ref().and_then(Kept::fingerprint) != args.over {
            let what = match current {
                Some(_) => "the keys there are others",
                None => "there are no keys",
            };
            return Err(AgentOpError::new(
                ERROR_CONFLICT,
                format!("the keys of {name} are not the ones to be replaced: {what}"),
            ));
        }
        let is_narrower = current.is_some_and(|kept| kept.left_by(&wanted) != kept);
        let left = self.narrow(&people, &person, &wanted)?;
        if !is_narrower || left.as_ref() != Some(&wanted) {
            self.join(&people, &person)?;
            self.open(&person, &class, &wanted)?;
        }
        Ok(Put {
            fingerprint: wanted.fingerprint(),
        })
    }

    fn narrow(
        &self,
        people: &People,
        person: &Person,
        wanted: &Kept,
    ) -> Result<Option<Kept>, AgentOpError> {
        let (name, keys) = (&person.name, self.keys());
        let Some((kept, _)) = keys.read(name)? else {
            return Ok(None);
        };
        let mut left = kept.left_by(wanted);
        if left.keys.is_empty() {
            let keeps_shell = wanted.opens == Opens::Shell;
            self.close(people, name, Some(person.uid), keeps_shell)?;
            return Ok(None);
        }
        if left == kept && !kept.is_ending {
            return Ok(Some(kept));
        }
        left.is_ending = true;
        keys.write(name, &left, person.group)?;
        self.sessions().end(name, person.uid, Whose::ThoseBefore)?;
        left.is_ending = false;
        keys.write(name, &left, person.group)?;
        Ok(Some(left))
    }

    fn open(&self, person: &Person, class: &Class, wanted: &Kept) -> Result<(), AgentOpError> {
        let (name, uid, has_shell) = (&person.name, person.uid, wanted.opens == Opens::Shell);
        match self.sshd().rules().map_err(unknown)? {
            Rules::Ours => {}
            rules => return Err(AgentOpError::new(ERROR_UNAVAILABLE, rules.problem())),
        }
        if has_shell {
            self.roots().close(name)?;
            self.slices().give(uid, class)?;
            self.enrol(SHELL, name)?;
        } else {
            self.expel(SHELL, name)?;
            self.slices().take(uid)?;
            self.roots().open(name, &person.home)?;
        }
        let other = self.sshd().overrules(name, has_shell).map_err(unknown)?;
        match other {
            None => self.keys().write(name, wanted, person.group),
            Some(other) => Err(AgentOpError::new(
                ERROR_UNAVAILABLE,
                format!(
                    "the files of sshd say {other} for {name} before the rules of keel, so no key is put in"
                ),
            )),
        }
    }

    pub(super) fn close(
        &self,
        people: &People,
        name: &str,
        uid: Option<u32>,
        keeps_shell: bool,
    ) -> Result<(), AgentOpError> {
        let keys = self.keys();
        let mut uids: BTreeSet<u32> = uid.into_iter().collect();
        match keys.read(name) {
            Ok(Some((kept, group))) => {
                uids.insert(kept.uid);
                keys.write(name, &Kept::closing(kept.uid, kept.opens), group)?;
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    account = name,
                    detail = error.detail(),
                    "the keys of an account that is closed are not read, and go all the same"
                );
                keys.remove(name)?;
            }
        }
        uids.retain(|uid| !people.is_of_another(*uid, name));
        let sessions = self.sessions();
        sessions.leave_nothing_behind(name)?;
        for uid in &uids {
            sessions.end(name, *uid, Whose::All)?;
        }
        self.roots().close(name)?;
        if !keeps_shell {
            self.expel(SHELL, name)?;
            for uid in uids {
                self.slices().take(uid)?;
            }
        }
        keys.remove(name)
    }

    pub(super) fn join(&self, people: &People, person: &Person) -> Result<bool, AgentOpError> {
        let name = &person.name;
        match people.is_member(CLIENTS, name) {
            Some(true) => return Ok(false),
            Some(false) => {}
            None => return Err(no_group(CLIENTS)),
        }
        let why = match people.administers(person) {
            Some(group) => Some(format!("belongs to the group {group} of administrators")),
            None => rules::may_command(&self.setup, name).map_err(unfit)?,
        };
        if let Some(why) = why {
            return Err(AgentOpError::new(
                ERROR_POLICY,
                format!(
                    "{name} {why}, so the agent leaves the way {name} logs in over SSH as it is"
                ),
            ));
        }
        let keys = self.keys();
        let (mut kept, group) = keys
            .read(name)?
            .unwrap_or_else(|| (Kept::closing(person.uid, Opens::Files), person.group));
        kept.is_ending = true;
        keys.write(name, &kept, group)?;
        self.enrol(CLIENTS, name)?;
        tracing::info!(
            account = name,
            group = CLIENTS,
            "the rules of keel for SSH hold for an account from now on"
        );
        self.sessions().end(name, person.uid, Whose::ThoseBefore)?;
        if kept.keys.is_empty() {
            keys.remove(name)?;
        } else {
            kept.is_ending = false;
            keys.write(name, &kept, group)?;
        }
        Ok(true)
    }

    fn enrol(&self, group: &str, name: &str) -> Result<(), AgentOpError> {
        match self.people()?.is_member(group, name) {
            Some(true) => Ok(()),
            Some(false) => self.set_member("-a", group, name),
            None => Err(no_group(group)),
        }
    }

    fn expel(&self, group: &str, name: &str) -> Result<(), AgentOpError> {
        match self.people()?.is_member(group, name) {
            Some(true) => self.set_member("-d", group, name),
            Some(false) | None => Ok(()),
        }
    }

    fn set_member(&self, how: &str, group: &str, name: &str) -> Result<(), AgentOpError> {
        let set = self.setup.done(GPASSWD, &[how, name, group], FOR_A_CALL);
        set.map_err(unfit)
    }

    fn leave(&self, account: &AgentAccount) -> Result<(), AgentOpError> {
        if !self.base.join(LIB).exists() {
            return Ok(());
        }
        let alone = self.alone(account.name())?;
        let _alone = alone.held();
        self.close(&self.people()?, account.name(), account.uid(), false)
    }

    fn look(&self, scope: &dyn AgentScope, asked: &Look) -> Result<Page, AgentOpError> {
        granted(scope)?;
        let keys = self.keys();
        let mut names = keys.names()?;
        let people = self.people()?;
        names.extend(people.members(SHELL).cloned());
        let mounts = self.mounts().ok();
        let mut page = Page {
            round: held(&self.shared.tended).as_ref().map(SeenRound::of),
            ..Page::default()
        };
        if asked.after.is_none() {
            page.server = Some(SeenServer::of(&self.sshd()));
        }
        if let Some(name) = &asked.account {
            let person = owner(scope, &people, name)?;
            page.login = Some(self.sshd().login(&people, &person));
        }
        let after = asked.after.as_deref();
        let mut left = names
            .into_iter()
            .filter(|name| after.is_none_or(|after| name.as_str() > after));
        for name in left.by_ref().take(PAGE) {
            let seen = self.seen(&keys, &people, mounts.as_ref(), &name);
            page.accounts.push(seen);
        }
        if left.next().is_some() {
            page.next = page.accounts.last().map(|seen| seen.account.clone());
        }
        Ok(page)
    }

    fn seen(&self, keys: &Keys, people: &People, mounts: Option<&Mounts>, name: &str) -> Seen {
        let person = people.person(name);
        let mut seen = Seen {
            account: name.to_owned(),
            uid: person.map(|person| person.uid),
            in_shell_group: people.is_member(SHELL, name) == Some(true),
            ..Seen::default()
        };
        match keys.read(name) {
            Ok(Some((kept, _))) => {
                seen.uid = Some(kept.uid);
                seen.fingerprint = kept.fingerprint();
                seen.opens = Some(kept.opens);
                seen.ending = kept.is_ending;
                seen.keys = kept
                    .keys
                    .iter()
                    .map(|(id, key)| SeenKey {
                        id: *id,
                        fingerprint: key.fingerprint(),
                    })
                    .collect();
            }
            Ok(None) => {}
            Err(error) => seen.unknown = Some(error.detail().to_owned()),
        }
        if let (Some(Opens::Files), Some(mounts), Some(person)) = (seen.opens, mounts, person) {
            seen.mounted = self.roots().is_open(mounts, name, &person.home).ok();
        }
        seen
    }
}

impl Rules {
    pub(super) fn problem(self) -> String {
        let what = match self {
            Self::Ours => "holds the rules of keel",
            Self::Changed => "is not as the setup has written it",
            Self::Absent => "is not there",
        };
        format!(
            "{} {what}, and it says how sshd treats the accounts of the sites; run keel panel setup ssh",
            rules::DROP_IN
        )
    }
}

impl SeenServer {
    fn of(sshd: &Sshd<'_, '_>) -> Self {
        let (rules, rules_unknown) = told(sshd.rules());
        let (listens, listens_unknown) = told(sshd.listens());
        let (host_keys, host_keys_unknown) = told(sshd.host_keys());
        Self {
            rules,
            rules_unknown,
            listens,
            listens_unknown,
            host_keys,
            host_keys_unknown,
        }
    }
}

impl SeenRound {
    fn of(tended: &Tended) -> Self {
        Self {
            seconds_ago: tended.at.elapsed().as_secs(),
            problems: tended.problems.iter().take(PROBLEMS_MAX).cloned().collect(),
        }
    }
}

pub(super) fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn granted(scope: &dyn AgentScope) -> Result<Class, AgentOpError> {
    Class::of(scope.policy()).map_err(|why| {
        AgentOpError::new(
            ERROR_POLICY,
            format!("the policy class {CLASS} is refused: {why}"),
        )
    })
}

pub(super) fn owner(
    scope: &dyn AgentScope,
    people: &People,
    name: &str,
) -> Result<Person, AgentOpError> {
    let account = scope.account(name)?;
    let person = people.person(name).cloned().ok_or_else(|| {
        AgentOpError::new(
            ERROR_NOT_FOUND,
            format!("the account {name} is not in the passwd of this server"),
        )
    })?;
    let is_the_same =
        account.uid() == Some(person.uid) && account.home() == Some(person.home.as_path());
    match is_the_same {
        true => Ok(person),
        false => Err(AgentOpError::new(
            ERROR_IO,
            format!("the account {name} has changed while the agent was looking at it"),
        )),
    }
}

fn told<T>(answer: Result<T, String>) -> (Option<T>, Option<String>) {
    match answer {
        Ok(answer) => (Some(answer), None),
        Err(why) => (None, Some(why)),
    }
}

fn unknown(why: String) -> AgentOpError {
    AgentOpError::new(ERROR_UNAVAILABLE, why)
}

pub(super) fn no_group(group: &str) -> AgentOpError {
    AgentOpError::new(
        ERROR_UNAVAILABLE,
        format!("the group {group} is not on this server, and keel panel setup ssh makes it"),
    )
}
