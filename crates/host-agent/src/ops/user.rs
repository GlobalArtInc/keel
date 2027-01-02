use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use keel_types::{AgentAccount, Id};
use nix::unistd::geteuid;
use rustix::fs::{self as at, AtFlags, Mode, OFlags};
use rustix::io::Errno;
use serde::Deserialize;
use serde_json::{Value, json};

use super::home::copy_of;
use super::homedir::{Fresh, Root, entry_owners};
use super::locks::{Claim, Held, Locks};
use super::reap::{self, Stopped};
use super::turns::Object;
use super::{Call, Context, Dest, OP_USER_DELETE, leaving};
use crate::accounts::{Accounts, User};
use crate::journal::{self, Stop};
use crate::policy::{Policy, UidRange, tool};
use crate::process;
use crate::protocol::{ERROR_EXEC_FAILED, ERROR_NOT_FOUND, Failure};

const DEFAULT_SHELL: &str = "/usr/sbin/nologin";
const NO_HOME: &str = "/nonexistent";
const EXPIRED_SINCE_EPOCH_DAY: &str = "1";
const NEVER_EXPIRES: &str = "";
const USER_BUSY: &str = "currently used by process";
const DELETE_ROUNDS: usize = 5;
const SILENCE_ROUNDS: usize = 2;
const ROUND_PAUSE: Duration = Duration::from_millis(200);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Create {
    name: String,
    #[serde(default)]
    shell: Option<String>,
    #[serde(default)]
    home: Option<Dest>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Delete {
    name: String,
    #[serde(default)]
    remove_home: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Modify {
    name: String,
    #[serde(default)]
    shell: Option<String>,
    #[serde(default)]
    locked: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Get {
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Check {
    name: String,
}

enum Home {
    Placed(PathBuf),
    Made(PathBuf),
}

impl Create {
    pub(super) fn plain(name: String) -> Self {
        Self {
            name,
            shell: None,
            home: None,
        }
    }
}

pub(super) fn create(
    context: &Arc<Context>,
    call: &Call<'_>,
    args: Create,
) -> Result<Value, Failure> {
    call.account_name(&args.name)?;
    let range = call.uid_range()?;
    if let Some(shell) = &args.shell {
        allowed_shell(call, shell)?;
    }
    let home = match &args.home {
        Some(dest) => Some(home_for(call, dest, &args.name)?),
        None => None,
    };
    let accounts = call.accounts();
    if let Some(user) = accounts.user(&args.name)? {
        call.ours(range, &user, &args.name)?;
        return Ok(describe(&user, false));
    }
    call.new_account_name(&args.name)?;
    let server = home_group(call, &accounts, range, &args.name)?;
    let mut taken: BTreeSet<u32> = accounts
        .users()?
        .iter()
        .map(|user| user.uid)
        .chain(accounts.groups()?.iter().map(|group| group.gid))
        .collect();
    taken.extend(home_owners(call, args.home.as_ref())?);
    taken.extend(context.leavings.uids());
    let id = free_id(range, &taken).ok_or_else(|| {
        Failure::policy(format!(
            "no free id is left in the uid_range {}..{}",
            range.from, range.to
        ))
    })?;
    drop_crontab(call.policy, &args.name)?;
    let account = AgentAccount::upcoming(&args.name, id);
    leaving::settle(context, call.product_id, &account)?;
    let made = match &home {
        Some(Home::Made(root)) => Some(Fresh::make(Root::open(root)?, &args.name)?),
        _ => None,
    };
    let tools = call.policy.tools();
    if let Err(failure) = add(
        call,
        &accounts,
        &args,
        id,
        home.as_ref(),
        made.as_ref(),
        server,
    ) {
        return Err(match made {
            Some(made) => left_behind(failure, made),
            None => failure,
        });
    }
    match accounts.user(&args.name)? {
        Some(user) => Ok(describe(&user, true)),
        None => Err(Failure::new(
            ERROR_EXEC_FAILED,
            format!(
                "{} exited 0 but {} is not an account afterwards",
                tools.useradd.display(),
                args.name
            ),
        )),
    }
}

fn home_owners(call: &Call<'_>, dest: Option<&Dest>) -> Result<BTreeSet<u32>, Failure> {
    let mut roots: Vec<&str> = call.naming.home_roots.iter().map(String::as_str).collect();
    if let Some(dest) = dest
        && !roots.contains(&dest.root.as_str())
    {
        roots.push(&dest.root);
    }
    let mut owners = BTreeSet::new();
    for root in roots {
        owners.extend(entry_owners(&call.root_dir(root)?)?);
    }
    Ok(owners)
}

fn home_for(call: &Call<'_>, dest: &Dest, account: &str) -> Result<Home, Failure> {
    if !call.naming.is_home_root(&dest.root) {
        return call.resolve(dest).map(Home::Placed);
    }
    if dest.name != account {
        return Err(Failure::policy(format!(
            "a home in the home root {} carries the name of its account {account}, not {}",
            dest.root, dest.name
        )));
    }
    call.root_dir(&dest.root).map(Home::Made)
}

fn home_group(
    call: &Call<'_>,
    accounts: &Accounts<'_>,
    range: UidRange,
    account: &str,
) -> Result<Option<u32>, Failure> {
    let Some(name) = call.naming.home_group.as_deref() else {
        return Ok(None);
    };
    let group = accounts.group(name)?.ok_or_else(|| {
        Failure::policy(format!(
            "the home group {name} of the policy is not a group of this host, and the agent makes no home the web server cannot enter"
        ))
    })?;
    if range.contains(group.gid) {
        return Err(Failure::policy(format!(
            "the home group {name} has the gid {}, inside the uid_range {}..{} of the accounts",
            group.gid, range.from, range.to
        )));
    }
    if group.members.iter().any(|member| member == account) {
        return Err(Failure::policy(format!(
            "the home group {name} lists {account} as a member, and a member of it enters every home"
        )));
    }
    Ok(Some(group.gid))
}

fn add(
    call: &Call<'_>,
    accounts: &Accounts<'_>,
    args: &Create,
    id: u32,
    home: Option<&Home>,
    made: Option<&Fresh>,
    server: Option<u32>,
) -> Result<(), Failure> {
    let range = call.uid_range()?;
    let id_text = id.to_string();
    let tools = call.policy.tools();
    let (gid, group_created) = match accounts.group(&args.name)? {
        Some(group) => {
            inside(range, group.gid, &args.name)?;
            (group.gid, false)
        }
        None => {
            process::succeed(
                &tools.groupadd,
                ["--gid", &id_text, &args.name],
                call.policy.timeout(tool::GROUPADD),
            )?;
            (id, true)
        }
    };
    let drop_group = || {
        if group_created {
            let _ = process::run(
                &tools.groupdel,
                [args.name.as_str()],
                call.policy.timeout(tool::GROUPDEL),
            );
        }
    };
    if let Some(made) = made
        && let Err(failure) = made.settle(id, gid, server)
    {
        drop_group();
        return Err(failure);
    }
    let gid_text = gid.to_string();
    let shell = args.shell.as_deref().unwrap_or(DEFAULT_SHELL);
    let (home_dir, create_home) = match (home, made) {
        (Some(Home::Placed(path)), _) => (path.display().to_string(), "--create-home"),
        (Some(Home::Made(_)), Some(made)) => {
            (made.path().display().to_string(), "--no-create-home")
        }
        _ => (NO_HOME.to_owned(), "--no-create-home"),
    };
    let argv: [&str; 10] = [
        "--uid",
        &id_text,
        "--gid",
        &gid_text,
        "--shell",
        shell,
        "--home-dir",
        &home_dir,
        create_home,
        &args.name,
    ];
    if let Err(failure) = process::succeed(&tools.useradd, argv, call.policy.timeout(tool::USERADD))
    {
        drop_group();
        return Err(failure);
    }
    Ok(())
}

fn left_behind(failure: Failure, made: Fresh) -> Failure {
    match made.discard() {
        Ok(()) => failure,
        Err(kept) => Failure::new(&failure.key, format!("{}; {}", failure.detail, kept.detail)),
    }
}

fn allowed_shell(call: &Call<'_>, shell: &str) -> Result<(), Failure> {
    if shell == DEFAULT_SHELL {
        return Ok(());
    }
    let shells = &call.policy.tools().shells;
    let refused = || {
        Failure::policy(format!(
            "the shell {shell} is neither {DEFAULT_SHELL} nor a shell listed in {}",
            shells.display()
        ))
    };
    if !shell.starts_with('/')
        || !shell
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '+' | '-'))
    {
        return Err(refused());
    }
    let listed = match fs::read_to_string(shells) {
        Ok(listed) => listed,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(Failure::io(shells.display(), &error)),
    };
    if listed.lines().any(|line| line.trim() == shell) {
        Ok(())
    } else {
        Err(refused())
    }
}

pub(super) struct Who<'a> {
    pub(super) actor: &'a str,
    pub(super) request_id: &'a str,
    pub(super) node: Option<Id>,
}

fn standing(call: &Call<'_>, name: &str) -> Result<Option<(User, PathBuf)>, Failure> {
    let Some(user) = call.accounts().user(name)? else {
        return Ok(None);
    };
    call.ours(call.uid_range()?, &user, name)?;
    let home = canonical_home(Path::new(&user.home))?;
    Ok(Some((user, home)))
}

fn canonical_home(home: &Path) -> Result<PathBuf, Failure> {
    let (Some(parent), Some(name)) = (home.parent(), home.file_name()) else {
        return Ok(home.to_owned());
    };
    match parent.canonicalize() {
        Ok(parent) => Ok(parent.join(name)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(home.to_owned())
        }
        Err(error) => Err(Failure::io(parent.display(), &error)),
    }
}

pub(super) fn claim(call: &Call<'_>, locks: &Locks, args: &Delete) -> Result<Claim, Failure> {
    call.account_name(&args.name)?;
    call.uid_range()?;
    let claim = match standing(call, &args.name)? {
        Some((_, home)) => locks.host_and([Object::Directory(home), copy_of(&args.name)]),
        None => locks.host(),
    };
    Ok(claim.then(locks.accounts_alone()))
}

pub(super) fn delete(
    context: &Arc<Context>,
    call: &Call<'_>,
    held: &Held,
    who: Who<'_>,
    args: Delete,
) -> Result<Option<Value>, Failure> {
    call.account_name(&args.name)?;
    let range = call.uid_range()?;
    let accounts = call.accounts();
    let Some((user, home)) = standing(call, &args.name)? else {
        drop_crontab(call.policy, &args.name)?;
        leaving::settle(context, call.product_id, &AgentAccount::absent(&args.name))?;
        return Ok(Some(json!({ "removed": false })));
    };
    if !held.covers(&Object::Directory(home)) {
        return Ok(None);
    }
    let remove_home = if call.bare() {
        args.remove_home && removable_home(call, &user)?
    } else {
        args.remove_home
    };
    let tools = call.policy.tools();
    process::succeed(
        &tools.usermod,
        [
            "--lock",
            "--expiredate",
            EXPIRED_SINCE_EPOCH_DAY,
            args.name.as_str(),
        ],
        call.policy.timeout(tool::USERMOD),
    )?;
    drop_crontab(call.policy, &args.name)?;
    let account = AgentAccount::new(&args.name, user.uid, &user.home);
    leaving::settle(context, call.product_id, &account)?;
    let mut argv = Vec::new();
    if remove_home {
        argv.push("--remove");
    }
    argv.push(&args.name);
    let timeout = call.policy.timeout(tool::USERDEL);
    let mut stopped = Stopped::default();
    let (rounds, outcome) = stop_then_delete(
        DELETE_ROUNDS,
        ROUND_PAUSE,
        || reap::stop_user(range, user.uid, &args.name, &mut stopped),
        || process::succeed(&tools.userdel, &argv, timeout).map(drop),
    );
    report(call, &who, &user, stopped, rounds);
    outcome?;
    if let Some(group) = accounts.group(&args.name)?
        && range.contains(group.gid)
        && group.members.is_empty()
    {
        process::succeed(
            &tools.groupdel,
            [args.name.as_str()],
            call.policy.timeout(tool::GROUPDEL),
        )?;
    }
    if call.bare() && args.remove_home {
        return Ok(Some(
            json!({ "removed": true, "home_removed": remove_home }),
        ));
    }
    Ok(Some(json!({ "removed": true })))
}

pub(crate) fn silence(
    policy: &Policy,
    proc_root: &Path,
    uid: u32,
    name: &str,
) -> Result<(), Failure> {
    for _ in 0..SILENCE_ROUNDS {
        drop_crontab(policy, name)?;
        reap::stop_account(proc_root, uid, name)?;
    }
    Ok(())
}

fn drop_crontab(policy: &Policy, name: &str) -> Result<(), Failure> {
    let spool = &policy.tools().cron_spool;
    let failed = |errno: Errno| Failure::io(spool.join(name).display(), &io::Error::from(errno));
    let dir = match at::open(
        spool,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(dir) => dir,
        Err(Errno::NOENT) => return Ok(()),
        Err(Errno::ACCESS) if !geteuid().is_root() => {
            tracing::warn!(
                path = %spool.display(),
                account = name,
                "the agent does not run as root and cannot read the crontabs, so no crontab of the account is removed"
            );
            return Ok(());
        }
        Err(errno) => return Err(failed(errno)),
    };
    match at::unlinkat(&dir, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(errno) => Err(failed(errno)),
    }
}

fn removable_home(call: &Call<'_>, user: &User) -> Result<bool, Failure> {
    let home = Path::new(&user.home);
    let (Some(parent), Some(name)) = (
        home.parent(),
        home.file_name().and_then(|name| name.to_str()),
    ) else {
        return Ok(false);
    };
    for root in &call.naming.home_roots {
        let dir = call.root_dir(root)?;
        if parent == dir && dir.join(name) == home {
            return match Root::open_if_safe(&dir)? {
                Some(root) => root.owned_by(name, user.uid),
                None => Ok(false),
            };
        }
    }
    Ok(false)
}

fn stop_then_delete<S, D>(
    rounds: usize,
    pause: Duration,
    mut stop: S,
    mut userdel: D,
) -> (usize, Result<(), Failure>)
where
    S: FnMut() -> Result<(), Failure>,
    D: FnMut() -> Result<(), Failure>,
{
    let mut round = 0;
    loop {
        round += 1;
        let outcome = stop().and_then(|()| userdel());
        match outcome {
            Err(failure)
                if round < rounds
                    && failure.key == ERROR_EXEC_FAILED
                    && failure.detail.contains(USER_BUSY) =>
            {
                thread::sleep(pause);
            }
            outcome => return (round, outcome),
        }
    }
}

fn report(call: &Call<'_>, who: &Who<'_>, user: &User, stopped: Stopped, rounds: usize) {
    if stopped != Stopped::default() || rounds > 1 {
        journal::processes_stopped(&Stop {
            op: OP_USER_DELETE,
            actor: who.actor,
            request_id: who.request_id,
            product: call.product_id,
            node: who.node,
            peer_uid: call.admitted,
            user: &user.name,
            uid: user.uid,
            sigterm: stopped.terminated,
            sigkill: stopped.killed,
            rounds,
        });
    }
}

pub(super) fn modify(context: &Context, call: &Call<'_>, args: Modify) -> Result<Value, Failure> {
    call.account_name(&args.name)?;
    let range = call.uid_range()?;
    if args.shell.is_none() && args.locked.is_none() {
        return Err(Failure::args(format!(
            "a change of {} names a shell, a lock or both",
            args.name
        )));
    }
    if let Some(shell) = &args.shell {
        allowed_shell(call, shell)?;
    }
    let accounts = call.accounts();
    let user = accounts
        .user(&args.name)?
        .ok_or_else(|| absent(&args.name))?;
    call.ours(range, &user, &args.name)?;
    if args.locked == Some(false) {
        context.leavings.check_free(&args.name)?;
    }
    let mut argv: Vec<&str> = Vec::new();
    if let Some(shell) = &args.shell {
        argv.extend(["--shell", shell.as_str()]);
    }
    match args.locked {
        Some(true) => argv.extend(["--lock", "--expiredate", EXPIRED_SINCE_EPOCH_DAY]),
        Some(false) => argv.extend(["--unlock", "--expiredate", NEVER_EXPIRES]),
        None => {}
    }
    argv.push(&args.name);
    process::succeed(
        &call.policy.tools().usermod,
        &argv,
        call.policy.timeout(tool::USERMOD),
    )?;
    let user = accounts
        .user(&args.name)?
        .ok_or_else(|| absent(&args.name))?;
    let mut value = describe_fields(&user);
    if let Some(locked) = args.locked {
        value["locked"] = json!(locked);
    }
    Ok(value)
}

fn absent(name: &str) -> Failure {
    Failure::new(
        ERROR_NOT_FOUND,
        format!("{name} is not an account of this host"),
    )
}

pub(super) fn get(call: &Call<'_>, args: Get) -> Result<Value, Failure> {
    call.account_name(&args.name)?;
    let range = call.uid_range()?;
    let user = call
        .accounts()
        .user(&args.name)?
        .ok_or_else(|| absent(&args.name))?;
    call.ours(range, &user, &args.name)?;
    Ok(describe_fields(&user))
}

pub(super) fn list(call: &Call<'_>, (): ()) -> Result<Value, Failure> {
    let listing = call.listing()?;
    let users: Vec<Value> = call
        .accounts()
        .users()?
        .iter()
        .filter(|user| listing.admits_user(user))
        .map(describe_fields)
        .collect();
    Ok(json!({ "users": users }))
}

pub(super) fn check(call: &Call<'_>, args: Check) -> Result<Value, Failure> {
    let range = call.uid_range()?;
    let valid = call.valid_name(&args.name)?;
    let reserved = valid && call.bare() && call.reserved(&args.name).is_some();
    if !valid || reserved {
        return Ok(json!({
            "name": args.name,
            "valid": valid,
            "reserved": reserved,
            "account": null,
            "homes": [],
            "available": false,
        }));
    }
    let accounts = call.accounts();
    let account = match accounts.user(&args.name)? {
        Some(user) if call.ours(range, &user, &args.name).is_ok() => "ours",
        Some(_) => "foreign",
        None => match accounts.group(&args.name)? {
            Some(group) if !range.contains(group.gid) => "foreign",
            _ => "free",
        },
    };
    let mut homes = Vec::new();
    let mut homes_free = true;
    for root in &call.naming.home_roots {
        let dir = call.root_dir(root)?;
        let free = match Root::open_if_safe(&dir)? {
            Some(root) => root.free(&args.name)?,
            None => false,
        };
        homes_free &= free;
        homes.push(json!({
            "root": root,
            "path": dir.join(&args.name).display().to_string(),
            "free": free,
        }));
    }
    let available = match account {
        "ours" => true,
        "free" => homes_free,
        _ => false,
    };
    Ok(json!({
        "name": args.name,
        "valid": true,
        "reserved": false,
        "account": account,
        "homes": homes,
        "available": available,
    }))
}

fn describe(user: &User, created: bool) -> Value {
    let mut value = describe_fields(user);
    value["created"] = json!(created);
    value
}

fn describe_fields(user: &User) -> Value {
    json!({
        "name": user.name,
        "uid": user.uid,
        "gid": user.gid,
        "home": user.home,
        "shell": user.shell,
    })
}

pub(super) fn inside(range: UidRange, id: u32, name: &str) -> Result<(), Failure> {
    if range.contains(id) {
        Ok(())
    } else {
        Err(Failure::policy(format!(
            "{name} has the id {id}, outside the uid_range {}..{} of this installation",
            range.from, range.to
        )))
    }
}

pub(super) fn free_id(range: UidRange, taken: &BTreeSet<u32>) -> Option<u32> {
    (range.from..=range.to).find(|id| !taken.contains(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lowest_id_free_as_both_uid_and_gid_is_chosen_inside_the_range() {
        let range = UidRange {
            from: 100_000,
            to: 100_003,
        };
        assert_eq!(free_id(range, &BTreeSet::new()), Some(100_000));
        let taken = [100_000, 100_001, 100_003].into_iter().collect();
        assert_eq!(free_id(range, &taken), Some(100_002));
        let full = (100_000..=100_003).collect();
        assert_eq!(free_id(range, &full), None);
        assert!(inside(range, 100_003, "hp_a").is_ok());
        let failure = inside(range, 1000, "hp_a").unwrap_err();
        assert_eq!(failure.key, crate::protocol::ERROR_POLICY);
        assert!(failure.detail.contains("1000"), "{}", failure.detail);
    }

    fn busy() -> Failure {
        Failure::new(
            ERROR_EXEC_FAILED,
            "userdel: user hp_a is currently used by process 7",
        )
    }

    fn rounds_of(busy_rounds: usize, limit: usize) -> (Vec<&'static str>, usize, bool) {
        let steps = std::cell::RefCell::new(Vec::new());
        let mut calls = 0;
        let (rounds, outcome) = stop_then_delete(
            limit,
            Duration::ZERO,
            || {
                steps.borrow_mut().push("stop");
                Ok(())
            },
            || {
                steps.borrow_mut().push("userdel");
                calls += 1;
                if calls <= busy_rounds {
                    Err(busy())
                } else {
                    Ok(())
                }
            },
        );
        (steps.into_inner(), rounds, outcome.is_ok())
    }

    #[test]
    fn a_busy_user_has_its_processes_stopped_again_before_each_further_round() {
        let (steps, rounds, done) = rounds_of(2, 5);
        assert!(done);
        assert_eq!(rounds, 3);
        assert_eq!(
            steps,
            ["stop", "userdel", "stop", "userdel", "stop", "userdel"]
        );
    }

    #[test]
    fn a_user_that_stays_busy_gets_exactly_the_rounds_allowed() {
        let (steps, rounds, done) = rounds_of(usize::MAX, 5);
        assert!(!done);
        assert_eq!(rounds, 5);
        assert_eq!(steps.iter().filter(|step| **step == "userdel").count(), 5);
    }
}
