use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use keel::agent::Policy;
use keel::setup::{Fault, Setup};

use super::{CLIENTS, PRODUCT, SHELL};

const USERS: &str = "/etc/passwd";
const GROUPS: &str = "/etc/group";
const GETENT: &str = "getent";
const SUDO: &str = "sudo";
const UNKNOWN_NAME: i32 = 2;
const FOR_A_QUESTION: Duration = Duration::from_secs(20);
const NO_SHELLS: [&str; 2] = ["nologin", "false"];
const OF_ADMINISTRATORS: [&str; 11] = [
    "adm",
    "admin",
    "disk",
    "docker",
    "incus-admin",
    "libvirt",
    "lxd",
    "root",
    "shadow",
    "sudo",
    "wheel",
];

#[derive(Debug)]
pub(super) struct Account {
    pub(super) name: String,
    pub(super) has_shell: bool,
    pub(super) number: u32,
    home: PathBuf,
    group: u32,
    is_client: bool,
    is_root: bool,
}

#[derive(Debug)]
struct Group {
    name: String,
    number: u32,
    members: Vec<String>,
}

#[derive(Debug)]
pub(super) struct People {
    accounts: Vec<Account>,
    groups: Vec<Group>,
    of_a_directory: Vec<String>,
}

impl People {
    pub(super) fn read(
        setup: &Setup<'_>,
        policy: &Policy,
        range: (u32, u32),
    ) -> Result<Self, Fault> {
        let users = setup.text(USERS)?.unwrap_or_default();
        let groups = setup.text(GROUPS)?.unwrap_or_default();
        let mut people = Self {
            accounts: accounts_of(&users, range),
            groups: groups_of(&groups),
            of_a_directory: Vec::new(),
        };
        let ours = [CLIENTS, SHELL];
        for group in &people.groups {
            let is_ours = ours.contains(&group.name.as_str());
            if !is_ours && !is_of_administrators(group) {
                continue;
            }
            for name in &group.members {
                if people.accounts.iter().any(|account| account.name == *name)
                    || people.of_a_directory.contains(name)
                {
                    continue;
                }
                is_plain(name)?;
                let answer = setup.ask(GETENT, &["passwd", name], FOR_A_QUESTION)?;
                if answer.status.code() == Some(UNKNOWN_NAME) {
                    continue;
                }
                answer.whole()?;
                people.of_a_directory.push(name.clone());
            }
        }
        people.are_apart(range, |account| {
            if account.has_shell && !policy.is_home(PRODUCT, &account.name, &account.home) {
                let home = account.home.display();
                return Ok(Some(format!(
                    "has a shell and the home {home}, which the panel does not give"
                )));
            }
            may_command(setup, &account.name)
        })?;
        Ok(people)
    }

    pub(super) fn clients(&self) -> impl Iterator<Item = &Account> {
        self.accounts.iter().filter(|account| account.is_client)
    }

    pub(super) fn others(&self) -> Vec<&str> {
        let known = self.accounts.iter().filter(|account| {
            !account.is_client
                && (account.is_root || account.has_shell || self.administers(account).is_some())
        });
        known
            .map(|account| account.name.as_str())
            .chain(self.of_a_directory.iter().map(String::as_str))
            .collect()
    }

    pub(super) fn members(&self, group: &str) -> Option<&[String]> {
        let found = self.groups.iter().find(|found| found.name == group);
        found.map(|group| group.members.as_slice())
    }

    pub(super) fn is_member(&self, group: &str, name: &str) -> bool {
        self.members(group)
            .is_some_and(|members| members.iter().any(|member| member == name))
    }

    pub(super) fn groups(&self, account: &Account) -> Vec<&str> {
        let groups = self.groups.iter().filter(|group| holds(group, account));
        groups.map(|group| group.name.as_str()).collect()
    }

    pub(super) fn groups_by_name(&self, name: &str) -> Vec<&str> {
        let account = self.accounts.iter().find(|account| account.name == name);
        account.map_or_else(Vec::new, |account| self.groups(account))
    }

    fn administers(&self, account: &Account) -> Option<&str> {
        let mut groups = self.groups.iter();
        let group = groups.find(|group| is_of_administrators(group) && holds(group, account))?;
        Some(&group.name)
    }

    fn are_apart(
        &self,
        (from, to): (u32, u32),
        otherwise: impl Fn(&Account) -> Result<Option<String>, Fault>,
    ) -> Result<(), Fault> {
        for account in &self.accounts {
            let name = &account.name;
            if account.is_client {
                is_plain(name)?;
                let why = match self.administers(account) {
                    Some(group) => Some(format!("belongs to the group {group} of administrators")),
                    None => otherwise(account)?,
                };
                if let Some(why) = why {
                    return Err(Fault::refused(
                        "administrator_in_range",
                        format!(
                            "{name} has a number of the accounts of the panel and {why}, so this may be a person who administers the server, and the setup would close SSH for that person. Give {name} a number outside {from}-{to}, the uid_range of agent.yaml, with usermod -u, and run the setup again"
                        ),
                    ));
                }
            } else {
                for ours in self.groups(account) {
                    if [CLIENTS, SHELL].contains(&ours) {
                        return Err(foreign_member(name, ours));
                    }
                }
            }
        }
        for name in &self.of_a_directory {
            for ours in [CLIENTS, SHELL] {
                if self.is_member(ours, name) {
                    return Err(foreign_member(name, ours));
                }
            }
        }
        self.others().into_iter().try_for_each(is_plain)
    }
}

fn may_command(setup: &Setup<'_>, name: &str) -> Result<Option<String>, Fault> {
    if !setup.has(SUDO) {
        return Ok(None);
    }
    let answer = setup.ask(SUDO, &["-n", "-l", "-U", name], FOR_A_QUESTION)?;
    let refusal = format!("User {name} is not allowed to run sudo on ");
    let mut lines = answer.out.trim().lines();
    let first = lines.next().unwrap_or_default();
    Ok(
        match first.starts_with(&refusal) && lines.next().is_none() {
            true => None,
            false => {
                Some("may run commands by sudo, or sudo does not say that it may not".to_owned())
            }
        },
    )
}

fn foreign_member(name: &str, group: &str) -> Fault {
    Fault::refused(
        "foreign_member",
        format!(
            "{name} belongs to the group {group} and is not an account of the panel, and the setup would close SSH for {name}. Take {name} out of the group with gpasswd -d {name} {group} and run the setup again"
        ),
    )
}

fn is_plain(name: &str) -> Result<(), Fault> {
    let is_odd = |c: char| c == ',' || c.is_whitespace() || c.is_control();
    match name.is_empty() || name.starts_with('-') || name.contains(is_odd) {
        false => Ok(()),
        true => Err(Fault::refused(
            "odd_name",
            format!(
                "sshd cannot be asked how it treats the account {name:?} because of its name; rename the account and run the setup again"
            ),
        )),
    }
}

fn is_of_administrators(group: &Group) -> bool {
    group.number == 0 || OF_ADMINISTRATORS.contains(&group.name.as_str())
}

fn holds(group: &Group, account: &Account) -> bool {
    group.number == account.group || group.members.contains(&account.name)
}

fn accounts_of(text: &str, (from, to): (u32, u32)) -> Vec<Account> {
    let (mut accounts, mut seen) = (Vec::new(), BTreeSet::new());
    for line in text.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        let [name, _, number, group, _, home, shell] = fields[..] else {
            continue;
        };
        let (Ok(number), Ok(group)) = (number.parse::<u32>(), group.parse()) else {
            continue;
        };
        if !seen.insert(name) {
            continue;
        }
        let program = Path::new(shell).file_name().unwrap_or_default();
        accounts.push(Account {
            name: name.to_owned(),
            has_shell: !NO_SHELLS.iter().any(|none| program == *none),
            number,
            home: PathBuf::from(home),
            group,
            is_client: (from..=to).contains(&number),
            is_root: number == 0,
        });
    }
    accounts
}

fn groups_of(text: &str) -> Vec<Group> {
    let lines = text.lines().filter_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        let [name, _, number, members] = fields[..] else {
            return None;
        };
        let members = members.split(',').filter(|member| !member.is_empty());
        Some(Group {
            name: name.to_owned(),
            number: number.parse().ok()?,
            members: members.map(str::to_owned).collect(),
        })
    });
    lines.collect()
}
