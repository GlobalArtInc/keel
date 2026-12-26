mod cron;
mod exec;
mod extension;
mod files;
mod fs;
mod group;
mod home;
mod homedir;
mod mariadb;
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
mod unfinished;
mod user;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use keel_types::without_value;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::accounts::{Accounts, User};
use crate::agent::AgentError;
use crate::policy::{Naming, Policy, Product, UidRange};
use crate::postgres::{self, Cluster};
use crate::protocol::{ERROR_UNKNOWN_OP, Failure, Request};
use crate::software;

pub use extension::{Operation, OperationCall, Template};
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
const CATALOGUE_PREFIX: &str = "host.";

const NAME_LIMIT: usize = 32;

pub(crate) struct Context {
    policy: Policy,
    admitted: u32,
    templates: PathBuf,
    compiled: BTreeMap<String, Template>,
    operations: BTreeMap<String, Operation>,
    serial: Mutex<()>,
    processes: Arc<plugin::Processes>,
    gauge: system::Gauge,
    software: software::Desk,
    databases: pgdump::Turns,
}

struct Call<'a> {
    policy: &'a Policy,
    admitted: u32,
    templates: &'a Path,
    compiled: &'a BTreeMap<String, Template>,
    product: &'a Product,
    naming: &'a Naming,
    product_id: &'a str,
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

impl Context {
    pub(crate) fn new(policy: Policy, admitted: u32, templates: PathBuf) -> Self {
        Self {
            policy,
            admitted,
            templates,
            compiled: BTreeMap::new(),
            operations: BTreeMap::new(),
            serial: Mutex::new(()),
            processes: Arc::default(),
            gauge: system::Gauge::default(),
            software: software::Desk::default(),
            databases: pgdump::Turns::default(),
        }
    }

    pub(crate) fn templates(&self) -> &Path {
        &self.templates
    }

    pub(crate) fn admitted(&self) -> u32 {
        self.admitted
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

    pub(crate) fn processes(&self) -> &plugin::Processes {
        &self.processes
    }

    pub(crate) fn class_of(&self, op: &str) -> Option<&str> {
        self.operations.get(op).map(Operation::class)
    }
}

pub(crate) fn execute(context: &Context, request: &Request) -> Result<Value, Failure> {
    if request.op == plugin::OP_ACCOUNT {
        let _serial = context
            .serial
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        return plugin::account(context, parse(&request.args)?);
    }
    if request.op == OP_SYSTEM_INFO {
        return system::info(
            &context.policy,
            &context.gauge,
            parse::<Empty>(&request.args).map(drop)?,
        );
    }
    let (Some(product), Some(naming)) = (
        context.policy.product(&request.product),
        context.policy.naming(&request.product),
    ) else {
        return Err(Failure::policy(format!(
            "the product {} has no section in the policy",
            request.product
        )));
    };
    let call = Call {
        policy: &context.policy,
        admitted: context.admitted,
        templates: &context.templates,
        compiled: &context.compiled,
        product,
        naming,
        product_id: &request.product,
    };
    if let Some(answer) = software::execute(&context.policy, &context.software, request) {
        return answer;
    }
    if let Some(answer) = pgdump::execute(&call, &context.databases, request) {
        return answer;
    }
    if request.op == OP_POSTGRES_CLUSTER {
        parse::<Empty>(&request.args)?;
        return postgres::info(&context.policy);
    }
    let _serial = context
        .serial
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let args = &request.args;
    if [OP_PKG_INSTALL, OP_PKG_REMOVE, OP_PKG_REFRESH].contains(&request.op.as_str()) {
        software::idle(&context.policy, &context.software)?;
    }
    match request.op.as_str() {
        OP_USER_CREATE => user::create(&call, parse(args)?),
        OP_USER_DELETE => user::delete(
            &call,
            user::Who {
                actor: &request.actor.login,
                request_id: &request.request_id,
            },
            parse(args)?,
        ),
        OP_USER_GET => user::get(&call, parse(args)?),
        OP_USER_LIST => user::list(&call, parse::<Empty>(args).map(drop)?),
        OP_USER_MODIFY => user::modify(&call, parse(args)?),
        OP_USER_CHECK => user::check(&call, parse(args)?),
        OP_POLICY_GET => policy_get(&call, parse::<Empty>(args).map(drop)?),
        OP_GROUP_CREATE => group::create(&call, parse(args)?),
        OP_GROUP_DELETE => group::delete(&call, parse(args)?),
        OP_GROUP_GET => group::get(&call, parse(args)?),
        OP_GROUP_LIST => group::list(&call, parse::<Empty>(args).map(drop)?),
        OP_FS_WRITE => fs::write(&call, parse(args)?),
        OP_FS_READ => fs::read(&call, parse(args)?),
        OP_FS_REMOVE => fs::remove(&call, parse(args)?),
        OP_FS_MKDIR => fs::mkdir(&call, parse(args)?),
        OP_FS_LIST => fs::list(&call, parse(args)?),
        OP_HOME_LIST => home::list(&call, parse(args)?),
        OP_HOME_MKDIR => home::mkdir(&call, parse(args)?),
        OP_HOME_RENAME => home::rename(&call, parse(args)?),
        OP_HOME_REMOVE => home::remove(&call, parse(args)?),
        OP_HOME_CHMOD => home::chmod(&call, parse(args)?),
        OP_HOME_READ => home::read(&call, parse(args)?),
        OP_HOME_WRITE => home::write(&call, parse(args)?),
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
        OP_MARIADB_EXEC => mariadb::exec(&call, parse(args)?),
        OP_POSTGRES_LOGIN => postgres_login(&call, parse::<Empty>(args).map(drop)?),
        other => match context.operations.get(other) {
            Some(operation) => extension::run(&call, operation, args),
            None => Err(Failure::new(
                ERROR_UNKNOWN_OP,
                format!("{other} is not an operation of the catalogue"),
            )),
        },
    }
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
