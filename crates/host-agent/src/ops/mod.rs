mod cron;
mod exec;
mod extension;
mod files;
mod fs;
mod group;
mod home;
mod homedir;
mod jobs;
mod leaving;
mod locks;
pub(crate) mod mariadb;
mod names;
mod pgdump;
mod pkg;
pub(crate) mod plugin;
mod quota;
mod reap;
mod seal;
mod service;
mod system;
mod template;
mod turns;
mod unfinished;
mod user;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use keel_types::{Id, without_value};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use self::turns::Object;
use crate::accounts::{Accounts, User};
use crate::agent::AgentError;
use crate::contact::{Contact, Contacts, Moment, Seen};
use crate::duty::Hold;
use crate::journal;
use crate::node::{self, Node, Updates};
use crate::peer::{Caller, Peer};
use crate::policy::{Naming, Policy, Product, UidRange};
use crate::postgres::{self, Cluster};
use crate::protocol::{ERROR_UNKNOWN_OP, Failure, Request};
use crate::software;

pub use extension::{Access, Operation, OperationCall, Template};
pub(crate) use extension::{Returned, of_the_agent};
pub use jobs::Jobs;
pub use leaving::Leaving;
pub(crate) use locks::{Claim, Held};
pub(crate) use pgdump::sweep_restores;
pub(crate) use unfinished::clear as clear_unfinished;
pub(crate) use user::silence;

const OP_USER_CREATE: &str = "host.user.create";
const OP_USER_DELETE: &str = "host.user.delete";
const OP_USER_GET: &str = "host.user.get";
const OP_USER_LIST: &str = "host.user.list";
const OP_USER_MODIFY: &str = "host.user.modify";
const OP_USER_CHECK: &str = "host.user.check";
const OP_POLICY_GET: &str = "host.policy.get";
const OP_GROUP_CREATE: &str = "host.group.create";
const OP_GROUP_DELETE: &str = "host.group.delete";
const OP_GROUP_GET: &str = "host.group.get";
const OP_GROUP_LIST: &str = "host.group.list";
const OP_FS_WRITE: &str = "host.fs.write";
const OP_FS_READ: &str = "host.fs.read";
const OP_FS_REMOVE: &str = "host.fs.remove";
const OP_FS_MKDIR: &str = "host.fs.mkdir";
const OP_FS_LIST: &str = "host.fs.list";
const OP_HOME_LIST: &str = "host.home.list";
const OP_HOME_MKDIR: &str = "host.home.mkdir";
const OP_HOME_RENAME: &str = "host.home.rename";
const OP_HOME_REMOVE: &str = "host.home.remove";
const OP_HOME_CHMOD: &str = "host.home.chmod";
const OP_HOME_READ: &str = "host.home.read";
const OP_HOME_WRITE: &str = "host.home.write";
const OP_HOME_WAY: &str = "host.home.way";
const OP_SERVICE_RELOAD: &str = "host.service.reload";
const OP_SERVICE_RESTART: &str = "host.service.restart";
const OP_SERVICE_LIST: &str = "host.service.list";
const OP_SERVICE_START: &str = "host.service.start";
const OP_SERVICE_STOP: &str = "host.service.stop";
const OP_SERVICE_STATUS: &str = "host.service.status";
const OP_TEMPLATE_APPLY: &str = "host.template.apply";
const OP_PKG_INSTALL: &str = "host.pkg.install";
const OP_PKG_REMOVE: &str = "host.pkg.remove";
const OP_PKG_GET: &str = "host.pkg.get";
const OP_PKG_REFRESH: &str = "host.pkg.refresh";
const OP_CRON_WRITE: &str = "host.cron.write";
const OP_CRON_REMOVE: &str = "host.cron.remove";
const OP_CRON_LIST: &str = "host.cron.list";
const OP_QUOTA_SET: &str = "host.quota.set";
const OP_QUOTA_LIST: &str = "host.quota.list";
const OP_EXEC: &str = "host.exec";
const OP_MARIADB_EXEC: &str = "mariadb.exec";
const OP_POSTGRES_CLUSTER: &str = "host.postgres.cluster";
const OP_POSTGRES_LOGIN: &str = "host.postgres.login";
const OP_SYSTEM_INFO: &str = "host.system.info";
const OP_NODE_FACTS: &str = "host.node.facts";
pub(crate) const OP_PANEL_SEEN: &str = "host.panel.seen";
const CATALOGUE_PREFIX: &str = "host.";
const CATALOGUE_CLASS: &str = "host";
const SOFTWARE: &str = "software";
const COPY_ANSWER_LIMIT: Duration = Duration::from_secs(24 * 60 * 60 + 30 * 60);

const BUILT_IN: [(&str, BuiltIn); 57] = [
    (OP_USER_GET, BuiltIn::Read),
    (OP_USER_LIST, BuiltIn::Read),
    (OP_USER_CHECK, BuiltIn::Read),
    (OP_POLICY_GET, BuiltIn::Read),
    (OP_GROUP_GET, BuiltIn::Read),
    (OP_GROUP_LIST, BuiltIn::Read),
    (OP_FS_READ, BuiltIn::Read),
    (OP_FS_LIST, BuiltIn::Read),
    (OP_SERVICE_LIST, BuiltIn::Read),
    (OP_SERVICE_STATUS, BuiltIn::Read),
    (OP_PKG_GET, BuiltIn::Read),
    (OP_CRON_LIST, BuiltIn::Read),
    (OP_QUOTA_LIST, BuiltIn::Read),
    (OP_SYSTEM_INFO, BuiltIn::Read),
    (OP_POSTGRES_CLUSTER, BuiltIn::Read),
    (software::OP_LIST, BuiltIn::Read),
    (software::OP_PREVIEW, BuiltIn::Read),
    (software::OP_PROGRESS, BuiltIn::Read),
    (OP_NODE_FACTS, BuiltIn::Read),
    (OP_PANEL_SEEN, BuiltIn::Contact),
    (OP_HOME_LIST, BuiltIn::HomeList),
    (OP_HOME_WAY, BuiltIn::HomeWay),
    (OP_HOME_READ, BuiltIn::HomeCopy),
    (OP_HOME_WRITE, BuiltIn::HomeCopy),
    (software::OP_INSTALL, BuiltIn::Software),
    (software::OP_REMOVE, BuiltIn::Software),
    (pgdump::OP_DUMP, BuiltIn::PostgresCopy),
    (pgdump::OP_IMPORT, BuiltIn::PostgresCopy),
    (OP_MARIADB_EXEC, BuiltIn::Mariadb),
    (OP_FS_REMOVE, BuiltIn::Removal),
    (OP_USER_DELETE, BuiltIn::Deletion),
    (OP_USER_CREATE, BuiltIn::Host),
    (OP_USER_MODIFY, BuiltIn::Host),
    (OP_GROUP_CREATE, BuiltIn::Host),
    (OP_GROUP_DELETE, BuiltIn::Host),
    (OP_FS_WRITE, BuiltIn::Host),
    (OP_FS_MKDIR, BuiltIn::Host),
    (OP_HOME_MKDIR, BuiltIn::Host),
    (OP_HOME_RENAME, BuiltIn::Host),
    (OP_HOME_REMOVE, BuiltIn::Host),
    (OP_HOME_CHMOD, BuiltIn::Host),
    (OP_SERVICE_RELOAD, BuiltIn::Host),
    (OP_SERVICE_RESTART, BuiltIn::Host),
    (OP_SERVICE_START, BuiltIn::Host),
    (OP_SERVICE_STOP, BuiltIn::Host),
    (OP_TEMPLATE_APPLY, BuiltIn::Host),
    (OP_PKG_INSTALL, BuiltIn::Host),
    (OP_PKG_REMOVE, BuiltIn::Host),
    (OP_PKG_REFRESH, BuiltIn::Host),
    (OP_CRON_WRITE, BuiltIn::Host),
    (OP_CRON_REMOVE, BuiltIn::Host),
    (OP_QUOTA_SET, BuiltIn::Host),
    (OP_EXEC, BuiltIn::Host),
    (OP_POSTGRES_LOGIN, BuiltIn::Host),
    (plugin::OP_ACCOUNT, BuiltIn::Host),
    (plugin::OP_SPAWN, BuiltIn::Process),
    (plugin::OP_STOP, BuiltIn::Process),
];

const NAME_LIMIT: usize = 32;
const KEPT_MODE: u32 = 0o600;

pub(crate) struct Context {
    policy: Policy,
    unread: Option<String>,
    admitted: u32,
    node: Option<Node>,
    run: Id,
    opt: PathBuf,
    contacts: Contacts,
    templates: PathBuf,
    compiled: BTreeMap<String, Template>,
    operations: BTreeMap<String, Operation>,
    holds: Vec<Hold>,
    leavings: leaving::Leavings,
    locks: locks::Locks,
    jobs: jobs::Table,
    processes: Arc<plugin::Processes>,
    gauge: system::Gauge,
    software: software::Desk,
}

struct Call<'a> {
    policy: &'a Policy,
    admitted: u32,
    templates: &'a Path,
    compiled: &'a BTreeMap<String, Template>,
    product: &'a Product,
    naming: &'a Naming,
    product_id: &'a str,
    jobs: &'a jobs::Table,
    accounts_seen: locks::AccountsSeen,
}

struct Listing<'c> {
    call: &'c Call<'c>,
    prefix: Option<&'c str>,
    range: UidRange,
}

impl Listing<'_> {
    fn admits(&self, name: &str, ids: &[u32]) -> bool {
        let named = match self.prefix {
            Some(prefix) => name.starts_with(prefix),
            None => self.call.bare_name(name).is_ok(),
        };
        named && ids.iter().all(|id| self.range.contains(*id))
    }

    fn admits_user(&self, user: &User) -> bool {
        if self.prefix.is_some() {
            self.admits(&user.name, &[user.uid])
        } else {
            self.admits(&user.name, &[user.uid, user.gid])
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Dest {
    root: String,
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuiltIn {
    Read,
    Contact,
    HomeList,
    HomeWay,
    HomeCopy,
    Host,
    Software,
    PostgresCopy,
    Mariadb,
    Removal,
    Deletion,
    Process,
}

impl BuiltIn {
    fn reads(self) -> bool {
        matches!(self, Self::Read | Self::HomeList | Self::HomeWay)
    }
}

pub(crate) enum Ended {
    Returned(Returned),
    Again,
}

impl Context {
    pub(crate) fn new(policy: Policy, admitted: u32, templates: PathBuf) -> Self {
        Self {
            policy,
            unread: None,
            admitted,
            node: None,
            run: Id::generate(),
            opt: PathBuf::from(node::DEFAULT_OPT),
            contacts: Contacts::of(Path::new(node::DEFAULT_STATE)),
            templates,
            compiled: BTreeMap::new(),
            operations: BTreeMap::new(),
            holds: Vec::new(),
            leavings: leaving::Leavings::default(),
            locks: locks::Locks::default(),
            jobs: jobs::Table::default(),
            processes: Arc::default(),
            gauge: system::Gauge::default(),
            software: software::Desk::default(),
        }
    }

    pub(crate) fn templates(&self) -> &Path {
        &self.templates
    }

    pub(crate) fn on_node(mut self, node: Node) -> Self {
        self.node = Some(node);
        self
    }

    pub(crate) fn without_policy(mut self, reason: &str) -> Self {
        self.policy = Policy::default();
        self.unread = Some(node::plain(reason));
        self
    }

    pub(crate) fn kept_in(mut self, opt: PathBuf, state: &Path) -> Self {
        self.jobs.tools_from(&opt);
        self.opt = opt;
        self.contacts = Contacts::of(state);
        self
    }

    pub(crate) fn recall_contact(&self) {
        self.contacts.recall();
    }

    pub(crate) fn node(&self) -> Option<Id> {
        self.node.as_ref().and_then(|node| node.node)
    }

    pub(crate) fn contact(&self) -> Option<Contact> {
        let known = self.contacts.last(Moment::now);
        match self.node {
            Some(_) => Some(known.unwrap_or_default()),
            None => known,
        }
    }

    pub(crate) fn admitted(&self) -> u32 {
        self.admitted
    }

    pub(crate) fn peer(&self, uid: u32) -> Option<Peer> {
        Peer::of(uid, self.admitted, self.node.is_some())
    }

    pub(crate) fn extend(
        &mut self,
        operations: Vec<Operation>,
        templates: Vec<Template>,
    ) -> Result<(), AgentError> {
        for operation in operations {
            let name = operation.name().to_owned();
            if name.starts_with(CATALOGUE_PREFIX) || name == OP_MARIADB_EXEC {
                return Err(AgentError::BuiltIn(name));
            }
            if operation.is_at_console() && operation.is_stream() {
                return Err(AgentError::StreamAtConsole(name));
            }
            if self.operations.insert(name.clone(), operation).is_some() {
                return Err(AgentError::OperationTwice(name));
            }
        }
        for template in templates {
            let id = template.id().to_owned();
            if self.compiled.insert(id.clone(), template).is_some() {
                return Err(AgentError::TemplateTwice(id));
            }
        }
        Ok(())
    }

    pub(crate) fn hold(&mut self, holds: Vec<Hold>) {
        self.holds.extend(holds);
    }

    pub(crate) fn holds(&self) -> &[Hold] {
        &self.holds
    }

    pub(crate) fn leaving(&mut self, leavings: Vec<Leaving>) {
        self.leavings.extend(leavings);
    }

    pub(crate) fn knows(&self, product: &str) -> bool {
        self.policy.product(product).is_some()
    }

    fn grants(&self, product: &str, class: &str) -> bool {
        self.policy
            .product(product)
            .is_some_and(|section| section.classes.contains_key(class))
    }

    pub(crate) fn unread(&self) -> Option<&str> {
        self.unread.as_deref()
    }

    pub(crate) fn empty_credentials(&self) -> Result<(), Failure> {
        jobs::empty_credentials(&self.policy)
    }

    pub(crate) fn processes(&self) -> &plugin::Processes {
        &self.processes
    }

    pub(crate) fn class_of(&self, op: &str) -> Option<&str> {
        self.operations.get(op).map(Operation::class)
    }

    pub(crate) fn answer_limit(&self, request: &Request) -> Duration {
        if copies_a_database(request) {
            return COPY_ANSWER_LIMIT;
        }
        if request.op == OP_HOME_WAY {
            return self.policy.answer_limit().min(home::WAY_ANSWER_LIMIT);
        }
        self.operations
            .get(&request.op)
            .and_then(Operation::limit)
            .unwrap_or_else(|| self.policy.answer_limit())
    }

    pub(crate) fn admit(&self, caller: Caller, request: &Request) -> Result<(), Failure> {
        self.addressed(caller, request)?;
        let op = request.op.as_str();
        match (op, caller) {
            (OP_NODE_FACTS, Caller::Kernel) => {
                return Err(Failure::policy(format!(
                    "{op} is an operation of a node, and this host is not a node of a cluster"
                )));
            }
            (OP_PANEL_SEEN, Caller::Console | Caller::Agent) => {
                return Err(Failure::policy(format!(
                    "{op} tells what the panel recorded, and the {caller} of the host is not the panel"
                )));
            }
            (OP_NODE_FACTS | OP_PANEL_SEEN, _) => return Ok(()),
            _ => {}
        }
        if let Some(reason) = &self.unread {
            return Err(Failure::policy(format!(
                "the policy of this node was not read, so it does nothing but tell of itself: {reason}"
            )));
        }
        let operation = self.operations.get(op);
        let at_console = operation.is_some_and(Operation::is_at_console);
        match caller {
            Caller::Kernel | Caller::Link | Caller::Agent if at_console => Err(Failure::policy(
                format!("{op} is called at the console of the host alone, not by its {caller}"),
            )),
            Caller::Kernel | Caller::Link => Ok(()),
            Caller::Console if at_console => Ok(()),
            Caller::Console | Caller::Agent if operation.is_some_and(Operation::is_stream) => {
                Err(Failure::policy(format!(
                    "{op} opens a stream, which the {caller} of the host is not handed"
                )))
            }
            Caller::Console => {
                let allowed = match operation {
                    Some(operation) => operation.access_of(&request.args) == Ok(Access::Read),
                    None => reads(op)?,
                };
                if allowed {
                    Ok(())
                } else {
                    Err(Failure::policy(format!(
                        "{op} changes the host, and the console of the host calls reads and the operations kept for it"
                    )))
                }
            }
            Caller::Agent => {
                if operation.is_some() || reads(op)? {
                    Ok(())
                } else {
                    Err(Failure::policy(format!(
                        "{op} changes the host, and a duty of a product calls the operations of that product and the reads of the catalogue"
                    )))
                }
            }
        }
    }

    fn addressed(&self, caller: Caller, request: &Request) -> Result<(), Failure> {
        let named = request.node.as_deref();
        if caller != Caller::Link {
            return match named {
                None => Ok(()),
                Some(_) => Err(Failure::policy(format!(
                    "the request names a node, and the {caller} of a host speaks to that host alone"
                ))),
            };
        }
        if named.is_none() && is_service(&request.op) {
            return Ok(());
        }
        let own = self
            .node()
            .ok_or_else(|| Failure::policy("the node is not enrolled yet"))?
            .to_string();
        match named {
            Some(named) if named == own => Ok(()),
            Some(named) => Err(Failure::policy(format!(
                "the request is for the node {named}, and this host is the node {own}"
            ))),
            None => Err(Failure::policy(format!(
                "the request names no node, and this host is the node {own}"
            ))),
        }
    }

    pub(crate) fn claim(&self, request: &Request) -> Result<Claim, Failure> {
        let op = request.op.as_str();
        let args = &request.args;
        let locks = &self.locks;
        match op {
            plugin::OP_ACCOUNT => return Ok(locks.host()),
            OP_SYSTEM_INFO | OP_NODE_FACTS | OP_PANEL_SEEN => return Ok(locks.read(op)),
            software::OP_LIST | software::OP_PREVIEW | software::OP_PROGRESS => {
                return Ok(locks.read(op));
            }
            software::OP_INSTALL | software::OP_REMOVE => {
                return Ok(locks.objects([Object::Named {
                    class: CATALOGUE_CLASS.to_owned(),
                    key: SOFTWARE.to_owned(),
                }]));
            }
            _ => {}
        }
        let call = self.call(&request.product)?;
        if let Some(operation) = self.operations.get(op) {
            return extension::claim(&call, locks, operation, args);
        }
        match built_in(op).ok_or_else(|| unknown(op))? {
            BuiltIn::Read | BuiltIn::Contact => Ok(locks.read(op)),
            BuiltIn::HomeList => Ok(locks.read(op).then(locks.shared_accounts())),
            BuiltIn::HomeWay => Ok(home::claim_way(locks, &parse(args)?)),
            BuiltIn::HomeCopy => home::claim_copy(locks, op, args),
            BuiltIn::Host => Ok(locks.host()),
            BuiltIn::PostgresCopy => pgdump::claim(&call, locks, request),
            BuiltIn::Mariadb => mariadb::claim(&call, locks, &parse(args)?),
            BuiltIn::Removal => fs::claim(&call, locks, &parse(args)?),
            BuiltIn::Deletion => user::claim(&call, locks, &parse(args)?),
            BuiltIn::Software | BuiltIn::Process => Err(unknown(op)),
        }
    }

    fn facts(&self) -> Value {
        let now = Moment::now();
        let updates = Updates::read(self.contacts.state());
        let ops: BTreeSet<&str> = BUILT_IN
            .iter()
            .map(|(name, _)| *name)
            .chain(self.operations.keys().map(String::as_str))
            .collect();
        json!({
            "run": self.run,
            "bootId": now.boot,
            "uptimeMs": now.uptime_ms(),
            "version": env!("CARGO_PKG_VERSION"),
            "previous": node::previous(&self.opt),
            "arch": std::env::consts::ARCH,
            "os": node::os(),
            "host": node::host(),
            "ops": ops,
            "policyError": self.unread,
            "held": updates.held,
            "trial": updates.trial,
            "lastUpdate": updates.last,
        })
    }

    fn section(&self, product: &str) -> Result<(&Product, &Naming), Failure> {
        self.policy
            .product(product)
            .zip(self.policy.naming(product))
            .ok_or_else(|| {
                Failure::policy(format!(
                    "the product {product} has no section in the policy"
                ))
            })
    }

    fn call<'a>(&'a self, product_id: &'a str) -> Result<Call<'a>, Failure> {
        let (product, naming) = self.section(product_id)?;
        Ok(Call {
            policy: &self.policy,
            admitted: self.admitted,
            templates: &self.templates,
            compiled: &self.compiled,
            product,
            naming,
            product_id,
            jobs: &self.jobs,
            accounts_seen: self.locks.accounts_seen(),
        })
    }
}

fn built_in(op: &str) -> Option<BuiltIn> {
    BUILT_IN
        .iter()
        .find(|(name, _)| *name == op)
        .map(|(_, known)| *known)
}

fn copies_a_database(request: &Request) -> bool {
    match request.op.as_str() {
        pgdump::OP_DUMP | pgdump::OP_IMPORT => true,
        OP_MARIADB_EXEC => mariadb::copies(&request.args),
        _ => false,
    }
}

fn reads(op: &str) -> Result<bool, Failure> {
    built_in(op).map(BuiltIn::reads).ok_or_else(|| unknown(op))
}

fn is_service(op: &str) -> bool {
    matches!(op, OP_NODE_FACTS | OP_PANEL_SEEN)
}

fn unknown(op: &str) -> Failure {
    Failure::new(
        ERROR_UNKNOWN_OP,
        format!("{op} is not an operation of the catalogue"),
    )
}

pub(crate) fn run(
    context: &Arc<Context>,
    peer: Peer,
    request: &Request,
    held: &mut Held,
) -> Result<Ended, Failure> {
    let args = &request.args;
    if let Some(operation) = context.operations.get(&request.op) {
        let call = context.call(&request.product)?;
        return extension::run(context, &call, peer, operation, args).map(Ended::Returned);
    }
    if request.op == OP_USER_DELETE {
        let who = user::Who {
            actor: &request.actor.login,
            request_id: &request.request_id,
            node: context.node(),
        };
        let call = context.call(&request.product)?;
        let deleted = user::delete(context, &call, held, who, parse(args)?)?;
        return Ok(deleted.map_or(Ended::Again, |data| Ended::Returned(Returned::plain(data))));
    }
    execute(context, peer, request, held).map(|data| Ended::Returned(Returned::plain(data)))
}

fn execute(
    context: &Arc<Context>,
    peer: Peer,
    request: &Request,
    held: &mut Held,
) -> Result<Value, Failure> {
    if request.op == OP_NODE_FACTS {
        return parse::<Map<String, Value>>(&request.args).map(|_| context.facts());
    }
    if request.op == OP_PANEL_SEEN {
        let seen: Seen = parse(&request.args)?;
        let restored = context.contacts.seen(&seen, &Moment::now())?;
        let answer = Ok(json!({}));
        if restored {
            let elapsed = held.since().elapsed();
            journal::record(peer, context.node(), request, None, &answer, elapsed);
        }
        return answer;
    }
    if request.op == plugin::OP_ACCOUNT {
        return plugin::account(context, parse(&request.args)?);
    }
    if request.op == OP_SYSTEM_INFO {
        return system::info(
            &context.policy,
            &context.gauge,
            parse::<Empty>(&request.args).map(drop)?,
        );
    }
    let node = context.node();
    if let Some(answer) = software::execute(&context.policy, &context.software, node, request) {
        return answer;
    }
    let call = context.call(&request.product)?;
    if let Some(answer) = pgdump::execute(&call, held.since(), request) {
        return answer;
    }
    let args = &request.args;
    if [OP_PKG_INSTALL, OP_PKG_REMOVE, OP_PKG_REFRESH].contains(&request.op.as_str()) {
        software::idle(&context.policy, &context.software)?;
    }
    match request.op.as_str() {
        OP_USER_CREATE => user::create(context, &call, parse(args)?),
        OP_USER_GET => user::get(&call, parse(args)?),
        OP_USER_LIST => user::list(&call, parse::<Empty>(args).map(drop)?),
        OP_USER_MODIFY => user::modify(context, &call, parse(args)?),
        OP_USER_CHECK => user::check(&call, parse(args)?),
        OP_POLICY_GET => policy_get(&call, parse::<Empty>(args).map(drop)?),
        OP_GROUP_CREATE => group::create(&call, parse(args)?),
        OP_GROUP_DELETE => group::delete(&call, parse(args)?),
        OP_GROUP_GET => group::get(&call, parse(args)?),
        OP_GROUP_LIST => group::list(&call, parse::<Empty>(args).map(drop)?),
        OP_FS_WRITE => fs::write(&call, parse(args)?),
        OP_FS_READ => fs::read(&call, parse(args)?),
        OP_FS_MKDIR => fs::mkdir(&call, parse(args)?),
        OP_FS_LIST => fs::list(&call, parse(args)?),
        OP_HOME_LIST => home::list(&call, parse(args)?),
        OP_HOME_MKDIR => home::mkdir(&call, parse(args)?),
        OP_HOME_RENAME => home::rename(&call, parse(args)?),
        OP_HOME_REMOVE => home::remove(&call, parse(args)?),
        OP_HOME_CHMOD => home::chmod(&call, parse(args)?),
        OP_HOME_READ => home::read(&call, parse(args)?),
        OP_HOME_WRITE => home::write(&call, parse(args)?),
        OP_HOME_WAY => home::way(&call, parse(args)?),
        OP_SERVICE_RELOAD => service::reload(&call, parse(args)?),
        OP_SERVICE_RESTART => service::restart(&call, parse(args)?),
        OP_SERVICE_LIST => service::list(&call, parse::<Empty>(args).map(drop)?),
        OP_SERVICE_START => service::start(&call, parse(args)?),
        OP_SERVICE_STOP => service::stop(&call, parse(args)?),
        OP_SERVICE_STATUS => service::status(&call, parse::<Empty>(args).map(drop)?),
        OP_TEMPLATE_APPLY => template::apply(&call, parse(args)?),
        OP_PKG_INSTALL => pkg::install(&call, parse(args)?),
        OP_PKG_REMOVE => pkg::remove(&call, parse(args)?),
        OP_PKG_GET => pkg::get(&call, parse(args)?),
        OP_PKG_REFRESH => pkg::refresh(&call, parse::<Empty>(args).map(drop)?),
        OP_CRON_WRITE => cron::write(&call, parse(args)?),
        OP_CRON_REMOVE => cron::remove(&call, parse(args)?),
        OP_CRON_LIST => cron::list(&call, parse::<Empty>(args).map(drop)?),
        OP_QUOTA_SET => quota::set(&call, parse(args)?),
        OP_QUOTA_LIST => quota::list(&call, parse(args)?),
        OP_EXEC => exec::exec(&call, parse(args)?),
        OP_FS_REMOVE => fs::remove(&call, parse(args)?),
        OP_MARIADB_EXEC => mariadb::exec(&call, held, parse(args)?),
        OP_POSTGRES_CLUSTER => postgres_cluster(&call, parse::<Empty>(args).map(drop)?),
        OP_POSTGRES_LOGIN => postgres_login(&call, parse::<Empty>(args).map(drop)?),
        other => Err(unknown(other)),
    }
}

#[cfg(test)]
fn answered(context: &Arc<Context>, request: &Request) -> Result<Returned, Failure> {
    let mut held = locks::held(&context.claim(request)?, Duration::from_secs(60))?;
    let peer = Peer {
        uid: context.admitted,
        caller: Caller::Kernel,
    };
    match run(context, peer, request, &mut held)? {
        Ended::Returned(returned) => Ok(returned),
        Ended::Again => panic!("{} has to wait once more", request.op),
    }
}

fn postgres_cluster(call: &Call<'_>, (): ()) -> Result<Value, Failure> {
    postgres::info(call.policy)
}

fn postgres_login(call: &Call<'_>, (): ()) -> Result<Value, Failure> {
    software::permitted(call.policy, postgres::PROGRAM)?;
    postgres::login(call.policy)
}

fn policy_get(call: &Call<'_>, (): ()) -> Result<Value, Failure> {
    Ok(json!({
        "names": call.naming.names.as_str(),
        "user_prefix": call.product.user_prefix,
        "uid_range": call
            .policy
            .uid_range()
            .map(|range| json!({ "from": range.from, "to": range.to })),
        "home_roots": call.naming.home_roots,
    }))
}

pub(crate) fn parse<T: DeserializeOwned>(value: &Value) -> Result<T, Failure> {
    let value = if value.is_null() {
        Value::Object(Default::default())
    } else {
        value.clone()
    };
    serde_json::from_value(value).map_err(|error| Failure::args(without_value(&error)))
}

impl Call<'_> {
    fn accounts(&self) -> Accounts<'_> {
        Accounts::new(self.policy)
    }

    fn uid_range(&self) -> Result<UidRange, Failure> {
        self.policy
            .uid_range()
            .ok_or_else(|| Failure::policy("the policy allots no uid_range to this installation"))
    }

    fn user_prefix(&self) -> Result<&str, Failure> {
        self.product.user_prefix.as_deref().ok_or_else(|| {
            Failure::policy(format!(
                "the product {} has no user_prefix in the policy",
                self.product_id
            ))
        })
    }

    fn drop_in_prefix(&self) -> Result<&str, Failure> {
        self.product.drop_in_prefix.as_deref().ok_or_else(|| {
            Failure::policy(format!(
                "the product {} has no drop_in_prefix in the policy",
                self.product_id
            ))
        })
    }

    fn bare(&self) -> bool {
        self.naming.bare()
    }

    fn account_name(&self, name: &str) -> Result<(), Failure> {
        if self.bare() {
            return self.bare_name(name);
        }
        let prefix = self.user_prefix()?;
        if valid_account_name(name, prefix) {
            Ok(())
        } else {
            Err(Failure::policy(format!(
                "the name {name} is not an account name under the prefix {prefix}"
            )))
        }
    }

    fn bare_name(&self, name: &str) -> Result<(), Failure> {
        if !names::bare(name) {
            return Err(Failure::policy(format!(
                "the name {name} is not an account name: a lowercase letter, then at most {} lowercase letters, digits, _ or -",
                names::BARE_NAME_LIMIT - 1
            )));
        }
        match names::claimed(self.policy, self.product_id, name) {
            Some(reason) => Err(Failure::policy(format!(
                "the account name is reserved: {reason}"
            ))),
            None => Ok(()),
        }
    }

    fn new_account_name(&self, name: &str) -> Result<(), Failure> {
        if !self.bare() {
            return Ok(());
        }
        match self.reserved(name) {
            Some(reason) => Err(Failure::policy(format!(
                "the account name is reserved: {reason}"
            ))),
            None => Ok(()),
        }
    }

    fn reserved(&self, name: &str) -> Option<String> {
        names::reserved(self.policy, self.product_id, name)
    }

    fn existing_account(&self, name: &str) -> Result<bool, Failure> {
        let range = self.uid_range()?;
        Ok(self
            .accounts()
            .user(name)?
            .is_some_and(|user| user.name == name && self.ours(range, &user, name).is_ok()))
    }

    fn valid_name(&self, name: &str) -> Result<bool, Failure> {
        if self.bare() {
            Ok(names::bare(name))
        } else {
            Ok(valid_account_name(name, self.user_prefix()?))
        }
    }

    fn ours(&self, range: UidRange, user: &User, name: &str) -> Result<(), Failure> {
        user::inside(range, user.uid, name)?;
        if self.bare() {
            user::inside(range, user.gid, name)?;
        }
        Ok(())
    }

    fn listing(&self) -> Result<Listing<'_>, Failure> {
        let prefix = if self.bare() {
            None
        } else {
            Some(self.user_prefix()?)
        };
        Ok(Listing {
            call: self,
            prefix,
            range: self.uid_range()?,
        })
    }

    fn home_of_account(&self, root: &Path, name: &str) -> Result<bool, Failure> {
        if self.bare_name(name).is_err() {
            return Ok(false);
        }
        let range = self.uid_range()?;
        Ok(self.accounts().user(name)?.is_some_and(|user| {
            user.name == name
                && range.contains(user.uid)
                && range.contains(user.gid)
                && Path::new(&user.home) == root.join(name)
        }))
    }

    fn names_accounts(&self, root: &str) -> bool {
        self.product.account_roots.iter().any(|named| named == root)
    }

    fn file_prefix(&self, root: &str) -> Result<&str, Failure> {
        if self.names_accounts(root) {
            self.user_prefix()
        } else {
            self.drop_in_prefix()
        }
    }

    fn resolve(&self, dest: &Dest) -> Result<PathBuf, Failure> {
        if self.bare() {
            return self.resolve_bare(dest);
        }
        let prefix = self.file_prefix(&dest.root)?;
        let root = self.policy.root(&dest.root).ok_or_else(|| {
            Failure::policy(format!("{} is not a file root of the policy", dest.root))
        })?;
        let named = if self.names_accounts(&dest.root) {
            valid_account_name(&dest.name, prefix)
        } else {
            valid_file_name(&dest.name, prefix)
        };
        if !named {
            return Err(Failure::policy(format!(
                "the name {} is not a file name under the prefix {prefix}",
                dest.name
            )));
        }
        let canonical = root.canonicalize().map_err(|error| {
            Failure::policy(format!(
                "the file root {} at {} is not reachable: {error}",
                dest.root,
                root.display()
            ))
        })?;
        plain_target(&canonical, &dest.name)
    }

    fn resolve_bare(&self, dest: &Dest) -> Result<PathBuf, Failure> {
        let canonical = self.root_dir(&dest.root)?;
        if self.names_accounts(&dest.root) {
            self.bare_name(&dest.name)?;
            if !self.existing_account(&dest.name)? {
                self.new_account_name(&dest.name)?;
            }
        } else if !self.naming.is_home_root(&dest.root) {
            let prefix = self.drop_in_prefix()?;
            if !valid_file_name(&dest.name, prefix) {
                return Err(Failure::policy(format!(
                    "the name {} is not a file name under the prefix {prefix}",
                    dest.name
                )));
            }
        } else if !self
            .product
            .drop_in_prefix
            .as_deref()
            .is_some_and(|prefix| valid_file_name(&dest.name, prefix))
            && !self.home_of_account(&canonical, &dest.name)?
        {
            return Err(Failure::policy(format!(
                "the name {} in the home root {} is neither under the prefix of the product nor the home of one of its accounts",
                dest.name, dest.root
            )));
        }
        plain_target(&canonical, &dest.name)
    }

    fn root_dir(&self, root: &str) -> Result<PathBuf, Failure> {
        let path = self
            .policy
            .root(root)
            .ok_or_else(|| Failure::policy(format!("{root} is not a file root of the policy")))?;
        path.canonicalize().map_err(|error| {
            Failure::policy(format!(
                "the file root {root} at {} is not reachable: {error}",
                path.display()
            ))
        })
    }

    fn check(&self, name: &str) -> Result<&[String], Failure> {
        self.policy
            .check(name)
            .ok_or_else(|| Failure::policy(format!("{name} is not a check of the policy")))
    }

    fn service(&self, name: &str) -> Result<(), Failure> {
        if postgres::of_the_panel(name) {
            return Err(Failure::policy(format!(
                "{name} runs the database of the panel, which the panel never controls"
            )));
        }
        if name == postgres::SERVICE {
            software::permitted(self.policy, postgres::PROGRAM)?;
            return Cluster::new(self.policy).ours();
        }
        if self.policy.allows_service(name) {
            Ok(())
        } else {
            Err(Failure::policy(format!(
                "{name} is not a service of the policy"
            )))
        }
    }
}

pub(crate) fn kept(path: &Path) -> Result<Option<Vec<u8>>, Failure> {
    files::Previous::read(path).map(|file| file.map(|file| file.content))
}

pub(crate) fn keep(path: &Path, content: &[u8]) -> Result<(), Failure> {
    files::place(path, content, KEPT_MODE, None)
}

fn plain_target(dir: &Path, name: &str) -> Result<PathBuf, Failure> {
    let target = dir.join(name);
    if let Ok(meta) = std::fs::symlink_metadata(&target)
        && meta.file_type().is_symlink()
    {
        return Err(Failure::policy(format!(
            "{} is a symbolic link, which the agent does not follow",
            target.display()
        )));
    }
    Ok(target)
}

fn valid_account_name(name: &str, prefix: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= NAME_LIMIT
        && name.len() > prefix.len()
        && name.starts_with(prefix)
        && chars
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn valid_file_name(name: &str, prefix: &str) -> bool {
    name.len() > prefix.len()
        && name.starts_with(prefix)
        && !name.contains('/')
        && !name.contains('\0')
        && !name.starts_with('.')
        && name != "."
        && name != ".."
}

const FILE_MODE_LIMIT: u32 = 0o1777;
const DIR_MODE_LIMIT: u32 = 0o3777;

fn parse_mode(text: &str, limit: u32) -> Option<u32> {
    u32::from_str_radix(text, 8)
        .ok()
        .filter(|mode| *mode <= limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Actor, ERROR_ARGS, ERROR_POLICY};
    use crate::stub::write_tool;

    const NODE: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z3";

    fn asked(op: &str, product: &str, args: Value) -> Request {
        Request {
            id: 1,
            op: op.to_owned(),
            actor: Actor {
                login: "alice".to_owned(),
                level: "user".to_owned(),
            },
            request_id: "r".to_owned(),
            product: product.to_owned(),
            node: None,
            args,
        }
    }

    fn own_node() -> Node {
        Node {
            version: 1,
            panel: "panel.example.net:1501".to_owned(),
            ca: "sha256:00".to_owned(),
            instance: None,
            node: Some(NODE.parse().unwrap()),
            release_key: None,
        }
    }

    fn admitted(context: &Context, request: &Request) -> [bool; 4] {
        let callers = [Caller::Kernel, Caller::Link, Caller::Console, Caller::Agent];
        callers.map(|caller| {
            let node = (caller == Caller::Link).then(|| NODE.to_owned());
            let request = Request {
                node,
                ..request.clone()
            };
            context.admit(caller, &request).is_ok()
        })
    }

    #[test]
    fn every_built_in_operation_has_its_access_and_its_callers_and_an_invented_one_leaves_no_entry()
    {
        let policy = Policy::parse("policy:\n  products:\n    demo: {}\n").unwrap();
        let context = Context::new(policy, 0, PathBuf::new()).on_node(own_node());
        let callers = |op: &str| admitted(&context, &asked(op, "demo", Value::Null));
        let mut listed = 0;
        for (known, names) in [
            (
                BuiltIn::Read,
                "host.user.get host.user.list host.user.check host.policy.get host.group.get \
                 host.group.list host.fs.read host.fs.list host.service.list host.service.status \
                 host.pkg.get host.cron.list host.quota.list host.system.info \
                 host.postgres.cluster host.software.list host.software.preview \
                 host.software.progress",
            ),
            (BuiltIn::HomeList, "host.home.list"),
            (BuiltIn::HomeWay, "host.home.way"),
            (BuiltIn::HomeCopy, "host.home.read host.home.write"),
            (
                BuiltIn::Host,
                "host.user.create host.user.modify host.group.create host.group.delete \
                 host.fs.write host.fs.mkdir host.home.mkdir host.home.rename host.home.remove \
                 host.home.chmod host.service.reload host.service.restart host.service.start \
                 host.service.stop host.template.apply \
                 host.pkg.install host.pkg.remove host.pkg.refresh host.cron.write \
                 host.cron.remove host.quota.set host.exec host.plugin.account \
                 host.postgres.login",
            ),
            (
                BuiltIn::Software,
                "host.software.install host.software.remove",
            ),
            (
                BuiltIn::PostgresCopy,
                "host.postgres.dump host.postgres.import",
            ),
            (BuiltIn::Mariadb, "mariadb.exec"),
            (BuiltIn::Removal, "host.fs.remove"),
            (BuiltIn::Deletion, "host.user.delete"),
            (BuiltIn::Process, "host.plugin.spawn host.plugin.stop"),
        ] {
            let read = matches!(known, BuiltIn::Read | BuiltIn::HomeList | BuiltIn::HomeWay);
            for name in names.split_whitespace() {
                assert_eq!(built_in(name), Some(known), "{name}");
                assert_eq!(callers(name), [true, true, read, read], "{name}");
                listed += 1;
            }
        }
        for (known, name, called) in [
            (BuiltIn::Read, "host.node.facts", [false, true, true, true]),
            (
                BuiltIn::Contact,
                "host.panel.seen",
                [true, true, false, false],
            ),
        ] {
            assert_eq!(built_in(name), Some(known), "{name}");
            assert_eq!(callers(name), called, "{name}");
            listed += 1;
        }
        assert_eq!(BUILT_IN.len(), listed);
        let claim = |op: &str, product: &str| context.claim(&asked(op, product, Value::Null));
        for (op, product, key) in [
            ("host.postgres.dump", "demo", ERROR_ARGS),
            ("host.invented", "demo", ERROR_UNKNOWN_OP),
            ("demo.invented", "demo", ERROR_UNKNOWN_OP),
            ("host.fs.read", "absent", ERROR_POLICY),
        ] {
            let Err(failure) = claim(op, product) else {
                panic!("{op} of {product} was admitted");
            };
            assert_eq!(failure.key, key, "{op}");
        }
        assert_eq!(context.locks.entries(), (0, 0));
        assert!(claim("host.system.info", "host").is_ok());
        assert_eq!(context.locks.entries(), (0, 1));
    }

    #[test]
    fn a_product_without_a_section_reaches_the_programs_of_the_host_and_nothing_else() {
        let context = Arc::new(Context::new(Policy::default(), 0, PathBuf::new()));
        let answer = |op: &str, args: Value| {
            answered(&context, &asked(op, "containers", args))
                .unwrap_err()
                .key
        };
        for op in ["host.software.install", "host.software.preview"] {
            let extra = json!({ "program": "containers", "engine": "docker" });
            assert_eq!(answer(op, extra), ERROR_ARGS, "{op}");
        }
        for op in ["host.service.list", "host.pkg.refresh"] {
            assert_eq!(answer(op, Value::Null), ERROR_POLICY, "{op}");
        }
    }

    #[test]
    fn work_in_a_home_is_closed_to_the_console_as_any_change_unless_it_is_kept_for_it() {
        let home = |_: &Value| {
            Ok(Access::Home {
                root: "homes".to_owned(),
                name: "keel-demo-a".to_owned(),
                beside: Vec::new(),
            })
        };
        let pack = |name| Operation::new(name, "probe", |_, args| Ok(args)).access(home);
        let kept = pack("probe.kept").at_console();
        let mut context = Context::new(Policy::default(), 0, PathBuf::new()).on_node(own_node());
        context
            .extend(vec![pack("probe.pack"), kept], Vec::new())
            .unwrap();
        for (op, called) in [
            ("probe.pack", [true, true, false, true]),
            ("probe.kept", [false, false, true, false]),
        ] {
            let request = asked(op, "demo", Value::Null);
            assert_eq!(admitted(&context, &request), called, "{op}");
        }
    }

    #[test]
    fn an_operation_waits_for_what_it_works_on_and_then_for_a_place_or_for_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for sub in ["dumps", "homes", "run"] {
            std::fs::create_dir(root.join(sub)).unwrap();
        }
        std::fs::write(root.join("run/.s.PGSQL.5433"), "").unwrap();
        write_tool(
            &root.join("getent"),
            &format!(
                "#!/bin/sh\n[ \"$3\" = kd_alice ] || exit 2\necho kd_alice:x:100000:100000::{}/homes/kd_alice:/bin/sh\n",
                root.display()
            ),
        );
        let policy = Policy::parse(&format!(
            "policy:\n  uid_range: {{ from: 100000, to: 100009 }}\n  file_roots: {{ dumps: {root}/dumps, homes: {root}/homes }}\n  exec_allow: [{{ mariadb: [/bin/false] }}, {{ mariadb-dump: [/bin/false] }}]\n  software: {{ allow: [postgresql] }}\n  products:\n    demo: {{ user_prefix: kd_, drop_in_prefix: keel-demo- }}\n  tools: {{ getent: {root}/getent, postgresql_socket: {root}/run }}\n",
            root = root.display()
        ))
        .unwrap();
        let context = Context::new(policy, 0, PathBuf::new());
        let place = json!({ "root": "dumps", "name": "keel-demo-1" });
        let site = json!({ "root": "homes", "name": "keel-demo-site" });
        let mariadb = |statement: &str| json!({ "statement": statement, "database": "kd_shop" });
        let directory =
            |name: &str| format!("the lock of the directory {}/homes/{name}", root.display());
        let changes = "one of the 64 places of the changes of objects";
        let host = "the lock of the host";
        let postgres = format!("the lock of the PostgreSQL database shop and {changes}");
        let copy = format!("the lock of the MariaDB database kd_shop and {changes}");
        let change = format!("the lock of the MariaDB database kd_shop and {host}");
        let copied = |op: &str| {
            format!("the lock of host copy kd_alice and one of the 8 places of host.home.{op}")
        };
        for (op, args, names) in [
            (
                "host.postgres.dump",
                json!({ "database": "shop", "dest": place }),
                postgres.clone(),
            ),
            (
                "host.postgres.import",
                json!({ "database": "shop", "source": place, "size": 1 }),
                postgres,
            ),
            (
                "mariadb.exec",
                json!({ "statement": "dump", "database": "kd_shop", "dest": place }),
                copy.clone(),
            ),
            (
                "mariadb.exec",
                json!({ "statement": "import", "database": "kd_shop", "source": place }),
                copy,
            ),
            ("mariadb.exec", mariadb("database.create"), change.clone()),
            ("mariadb.exec", mariadb("database.drop"), change),
            (
                "mariadb.exec",
                json!({ "statement": "database.list" }),
                host.to_owned(),
            ),
            (
                "host.software.install",
                Value::Null,
                format!("the lock of host software and {changes}"),
            ),
            (
                "host.fs.remove",
                json!({ "dest": site, "recursive": true }),
                format!("{} and {host}", directory("keel-demo-site")),
            ),
            ("host.fs.remove", json!({ "dest": site }), host.to_owned()),
            (
                "host.user.delete",
                json!({ "name": "kd_alice" }),
                format!(
                    "the locks of the directory {}/homes/kd_alice and 1 more and {host} and the lock of the accounts",
                    root.display()
                ),
            ),
            (
                "host.user.delete",
                json!({ "name": "kd_bob" }),
                format!("{host} and the lock of the accounts"),
            ),
            ("host.fs.write", Value::Null, host.to_owned()),
            (
                "host.home.read",
                json!({ "user": "kd_alice", "path": "a", "dest": place }),
                copied("read"),
            ),
            (
                "host.home.write",
                json!({ "user": "kd_alice", "path": "a", "source": place }),
                copied("write"),
            ),
        ] {
            let claim = context.claim(&asked(op, "demo", args.clone()));
            let claim = claim.unwrap_or_else(|failure| panic!("{op} {args}: {failure:?}"));
            assert_eq!(claim.names(), names, "{op} {args}");
        }
    }

    #[test]
    fn a_copy_of_a_database_answers_later_than_every_process_limit_and_the_rest_as_configured() {
        let policy = Policy::parse("policy:\n  timeouts: { answer_seconds: 5 }\n").unwrap();
        let context = Context::new(policy, 0, PathBuf::new());
        let limit = |op: &str, statement: &str| {
            let request = json!({
                "id": 1,
                "op": op,
                "actor": { "login": "alice", "level": "user" },
                "request_id": "r",
                "product": "demo",
                "args": { "statement": statement },
            });
            context.answer_limit(&serde_json::from_value(request).unwrap())
        };
        for (op, statement) in [
            ("host.postgres.dump", ""),
            ("host.postgres.import", ""),
            ("mariadb.exec", "dump"),
            ("mariadb.exec", "import"),
        ] {
            assert!(
                limit(op, statement) > Duration::from_secs(24 * 60 * 60),
                "{op} {statement}"
            );
        }
        for (op, statement) in [("mariadb.exec", "grant"), ("host.fs.remove", "dump")] {
            assert_eq!(limit(op, statement), Duration::from_secs(5), "{op}");
        }
    }

    #[test]
    fn a_refusal_of_the_arguments_does_not_repeat_the_value_that_was_sent() {
        #[derive(Debug, Deserialize)]
        #[allow(dead_code)]
        struct Args {
            count: u32,
            access: Option<Mark>,
        }
        #[derive(Debug, Deserialize)]
        enum Mark {
            On,
            Off,
        }
        let secret = "hunter2, expected hunter2";
        for (sent, expected) in [
            (json!({ "count": secret }), "invalid type, expected u32"),
            (
                json!({ "count": 1, "access": secret }),
                "unknown variant, expected `On` or `Off`",
            ),
            (Value::Null, "missing field `count`"),
        ] {
            let failure = parse::<Args>(&sent).unwrap_err();
            assert_eq!(
                (failure.key.as_str(), failure.detail.as_str()),
                ("host.error.args", expected)
            );
        }
    }

    #[test]
    fn account_names_carry_the_prefix_and_the_characters_the_tools_accept() {
        assert!(valid_account_name("hp_site", "hp_"));
        assert!(valid_account_name("hp_a-1", "hp_"));
        assert!(!valid_account_name("hp_", "hp_"));
        assert!(!valid_account_name("site", "hp_"));
        assert!(!valid_account_name("hp_Site", "hp_"));
        assert!(!valid_account_name("hp_a b", "hp_"));
        assert!(!valid_account_name("hp_../x", "hp_"));
        assert!(!valid_account_name(
            &format!("hp_{}", "a".repeat(30)),
            "hp_"
        ));
        assert!(valid_account_name("root", "ro"));
    }

    #[test]
    fn file_names_carry_the_prefix_and_no_path_separator() {
        assert!(valid_file_name("keel-dns-a.org.zone", "keel-dns-"));
        assert!(!valid_file_name("keel-dns-", "keel-dns-"));
        assert!(!valid_file_name("a.org.zone", "keel-dns-"));
        assert!(!valid_file_name("keel-dns-../x.zone", "keel-dns-"));
        assert!(!valid_file_name("keel-dns-a/b.zone", "keel-dns-"));
        assert!(!valid_file_name("keel-dns-a\0", "keel-dns-"));
        assert!(!valid_file_name(".keel-dns-a", "keel-dns-"));
        assert!(!valid_file_name("..", ""));
        assert!(!valid_file_name(".", ""));
    }

    #[test]
    fn modes_are_octal_and_carry_no_setuid_bit_nor_a_setgid_bit_on_a_file() {
        assert_eq!(parse_mode("0644", FILE_MODE_LIMIT), Some(0o644));
        assert_eq!(parse_mode("640", FILE_MODE_LIMIT), Some(0o640));
        assert_eq!(parse_mode("1777", FILE_MODE_LIMIT), Some(0o1777));
        assert_eq!(parse_mode("4755", FILE_MODE_LIMIT), None);
        assert_eq!(parse_mode("2755", FILE_MODE_LIMIT), None);
        assert_eq!(parse_mode("2775", DIR_MODE_LIMIT), Some(0o2775));
        assert_eq!(parse_mode("4755", DIR_MODE_LIMIT), None);
        assert_eq!(parse_mode("6775", DIR_MODE_LIMIT), None);
        assert_eq!(parse_mode("0o644", FILE_MODE_LIMIT), None);
        assert_eq!(parse_mode("778", FILE_MODE_LIMIT), None);
        assert_eq!(parse_mode("17777", DIR_MODE_LIMIT), None);
        assert_eq!(parse_mode("", FILE_MODE_LIMIT), None);
    }
}
