use std::path::PathBuf;

use keel::prelude::*;
use keel::sdk::chrono::{DateTime, Utc};

use crate::PRODUCT;
use crate::crontabs::Crontabs;
use crate::limits::Limits;
use crate::store::{Kept, Store};
use crate::tasks::{List, Task};

const PUT: &str = "hosting.schedule.put";
const LOOK: &str = "hosting.schedule.look";
const CLASS: &str = "schedule";
pub(crate) const ERROR_ARGS: &str = "host.error.args";
pub(crate) const ERROR_CONFLICT: &str = "host.error.conflict";
pub(crate) const ERROR_IO: &str = "host.error.io";
pub(crate) const ERROR_NOT_FOUND: &str = "host.error.not_found";
pub(crate) const ERROR_POLICY: &str = "host.error.policy";
const PAGE_ACCOUNTS: usize = 200;
const PAGE_TASKS: usize = 10_000;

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
    tasks: Vec<Task>,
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
struct Asked {
    #[serde(default)]
    after: Option<String>,
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Page {
    accounts: Vec<Seen>,
    next: Option<String>,
    crontabs_unknown: Option<String>,
}

#[derive(Default, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct Seen {
    account: String,
    uid: Option<u32>,
    fingerprint: Option<String>,
    closed: bool,
    tasks: Vec<SeenTask>,
    list_unknown: Option<String>,
    crontab: Option<usize>,
    crontab_unknown: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde", rename_all = "camelCase")]
#[schemars(crate = "keel::sdk::schemars", rename_all = "camelCase")]
struct SeenTask {
    id: Id,
    fingerprint: String,
    next: Option<DateTime<Utc>>,
    next_unknown: Option<String>,
}

#[derive(Clone)]
struct Server {
    base: PathBuf,
}

pub(crate) fn all() -> Vec<AgentOp> {
    Server::at("/").ops()
}

pub(crate) fn leaving() -> AgentLeaving {
    Server::at("/").leaving()
}

impl Server {
    fn at(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    fn store(&self) -> Store {
        Store::at(&self.base)
    }

    fn ops(&self) -> Vec<AgentOp> {
        let (putting, looking) = (self.clone(), self.clone());
        vec![
            AgentOp::new::<Wanted, Put>(PUT, move |scope, args| putting.put(scope, args))
                .policy(CLASS),
            AgentOp::read::<Asked, Page>(LOOK, move |scope, args| looking.look(scope, &args))
                .policy(CLASS),
        ]
    }

    fn leaving(&self) -> AgentLeaving {
        let (left, bare) = (self.store(), self.store());
        AgentLeaving::new(PRODUCT, move |_, account| left.forget(account.name()))
            .policy(CLASS)
            .without_section(move |account| bare.forget(account.name()))
    }

    fn put(&self, scope: &dyn AgentScope, args: Wanted) -> Result<Put, AgentOpError> {
        let refused = |why: String| AgentOpError::new(ERROR_ARGS, why);
        let limits = Limits::of(scope.policy())?;
        let account = scope.account(&args.account)?;
        let name = account.name();
        let uid = account.uid().ok_or_else(|| {
            AgentOpError::new(ERROR_NOT_FOUND, format!("the account {name} has no uid"))
        })?;
        let list = List::of(args.closed, args.tasks).map_err(refused)?;
        let store = self.store();
        let current = store.read(name)?.map(|kept| kept.list);
        if current.as_ref().map(List::fingerprint) != args.over {
            let what = match current {
                Some(_) => "the list there is another one",
                None => "there is no list",
            };
            return Err(AgentOpError::new(
                ERROR_CONFLICT,
                format!("the schedule of {name} is not the one to be replaced: {what}"),
            ));
        }
        list.admitted(current.as_ref(), &limits, Utc::now())
            .map_err(refused)?;
        if list.tasks().is_empty() {
            store.remove(name)?;
            return Ok(Put { fingerprint: None });
        }
        let fingerprint = Some(list.fingerprint());
        store.write(name, &Kept { uid, list })?;
        Ok(Put { fingerprint })
    }

    fn look(&self, scope: &dyn AgentScope, asked: &Asked) -> Result<Page, AgentOpError> {
        Limits::of(scope.policy())?;
        let store = self.store();
        let mut names = store.names()?;
        let mut page = Page::default();
        let found = Crontabs::open(&self.base).and_then(|crontabs| {
            let named = crontabs.names()?;
            Ok((crontabs, named))
        });
        let crontabs = match found {
            Ok((crontabs, named)) => {
                names.extend(named);
                Some(crontabs)
            }
            Err(why) => {
                page.crontabs_unknown = Some(why);
                None
            }
        };
        let (now, mut looked, mut tasks, mut last) = (Utc::now(), 0, 0, None);
        for name in names {
            if asked.after.as_ref().is_some_and(|after| name <= *after) {
                continue;
            }
            if looked == PAGE_ACCOUNTS || tasks >= PAGE_TASKS {
                page.next = last;
                break;
            }
            looked += 1;
            let listed = match store.read(&name) {
                Ok(kept) => kept.map(|kept| Seen::of(&kept, now)),
                Err(error) => Some(Seen {
                    list_unknown: Some(error.detail().to_owned()),
                    ..Seen::default()
                }),
            };
            let lines = crontabs.as_ref().map(|crontabs| crontabs.lines(&name));
            let seen = match listed {
                Some(seen) => Some(seen.counting(lines)),
                None if matches!(lines, None | Some(Ok(0))) => None,
                None => unlisted(scope, &name, lines),
            };
            if let Some(mut seen) = seen {
                tasks += seen.tasks.len();
                seen.account.clone_from(&name);
                page.accounts.push(seen);
            }
            last = Some(name);
        }
        Ok(page)
    }
}

impl Seen {
    fn of(kept: &Kept, now: DateTime<Utc>) -> Self {
        let is_closed = kept.list.is_closed();
        let told = |task: &Task| {
            let next = (task.enabled && !is_closed)
                .then(|| task.next(now))
                .transpose();
            SeenTask {
                id: task.id,
                fingerprint: task.fingerprint(),
                next_unknown: next.as_ref().err().map(ToString::to_string),
                next: next.unwrap_or_default(),
            }
        };
        Self {
            uid: Some(kept.uid),
            fingerprint: Some(kept.list.fingerprint()),
            closed: is_closed,
            tasks: kept.list.tasks().iter().map(told).collect(),
            ..Self::default()
        }
    }

    fn counting(mut self, lines: Option<Result<usize, String>>) -> Self {
        match lines {
            Some(Ok(lines)) => self.crontab = Some(lines),
            Some(Err(why)) => self.crontab_unknown = Some(why),
            None => {}
        }
        self
    }
}

fn unlisted(
    scope: &dyn AgentScope,
    name: &str,
    lines: Option<Result<usize, String>>,
) -> Option<Seen> {
    let refused = match scope.account(name) {
        Ok(_) => return Some(Seen::default().counting(lines)),
        Err(error) if error.key() == ERROR_NOT_FOUND => return None,
        Err(error) if error.key() == ERROR_POLICY => match scope.has_account(name) {
            Ok(true) => error,
            Ok(false) => return None,
            Err(unknown) => unknown,
        },
        Err(error) => error,
    };
    let why = refused.detail().to_owned();
    Some(Seen::default().counting(Some(Err(why))))
}

#[cfg(test)]
mod tests;
