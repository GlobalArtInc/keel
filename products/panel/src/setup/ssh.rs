mod config;
mod door;
mod people;
mod sessions;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::str::FromStr;
use std::time::Duration;

use keel::agent::{POLICY, Policy};
use keel::policy_text::{Unfit, with_class};
use keel::sdk::serde_json::Value;
use keel::setup::{Fault, Found, Package, Refresh, Rights, Service, Setup};

use config::{Config, Connection, Trial, fits};
use door::{Door, Open};
use people::People;
use sessions::Session;

const DROP_IN: &str = "/etc/ssh/sshd_config.d/keel-panel-access.conf";
const TEXT: &str = include_str!("ssh/keel-panel-access.conf");
const EARLIER_TEXTS: [&str; 0] = [];
const CLIENTS: &str = "keel-panel-clients";
const SHELL: &str = "keel-panel-shell";
const CHANGES_OTHERS: &str = "ssh_changes_others";
const REFUSED: &str = "sshd_check";
const PACKAGES: [Package; 1] = [Package {
    name: "openssh-server",
    unit: Some(SSH.unit),
}];
const SSH: Service = Service {
    unit: "ssh.service",
    refresh: Refresh::Reload,
};
const AGENT: Service = Service {
    unit: "keel-privileged.service",
    refresh: Refresh::Restart,
};
const KEPT_POLICY: &str = "/etc/keel/agent.yaml.before-ssh";
const PRODUCT: &str = "panel";
const CLASS: &str = "access";
const INSIDE: &str = "{ shell: allow }";
const PLAIN: Rights = Rights {
    user: "root",
    group: "root",
    mode: 0o644,
};
const PASSABLE: Rights = Rights {
    mode: 0o711,
    ..PLAIN
};
const FOLDERS: [&str; 3] = [
    "/var/lib/keel-access",
    "/var/lib/keel-access/keys",
    "/var/lib/keel-access/roots",
];
const SSHD: &str = "sshd";
const ROOT: &str = "root";
const ROOT_LOGIN: &str = "permitrootlogin";
const OF_ROOT: [&str; 6] = [
    ROOT_LOGIN,
    "passwordauthentication",
    "allowusers",
    "denyusers",
    "allowgroups",
    "denygroups",
];
const SYSTEMCTL: &str = "systemctl";
const GROUPADD: &str = "groupadd";
const GPASSWD: &str = "gpasswd";
const FOR_A_QUESTION: Duration = Duration::from_secs(20);
const FOR_A_CHANGE: Duration = Duration::from_secs(60);
const NAMED: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Kept {
    All,
    Nobody,
    Named(BTreeSet<String>),
}

struct Allowed {
    policy: Policy,
    range: (u32, u32),
    is_shell_allowed: bool,
    added: Option<(Found, String)>,
}

struct Proof {
    door: Door,
    before: Before,
    open: Option<Open>,
}

struct Before {
    config: Config,
    listens: String,
    root: Vec<String>,
    keeps_root_out: Option<&'static str>,
    others: Vec<(String, String)>,
}

impl FromStr for Kept {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        match text {
            "all" => return Ok(Self::All),
            "none" => return Ok(Self::Nobody),
            _ => {}
        }
        let names: BTreeSet<String> = text.split(',').map(str::to_owned).collect();
        match names.contains("") {
            false => Ok(Self::Named(names)),
            true => Err("say all, none or the names of the accounts with a comma between".into()),
        }
    }
}

pub(super) fn steps(setup: &mut Setup<'_>, kept: Option<&Kept>) -> Result<(), Fault> {
    let allowed = Allowed::read(setup)?;
    let people = People::read(setup, &allowed.policy, allowed.range)?;
    let shells = shells_of(setup, &people, &allowed, kept)?;
    let found = setup.file(DROP_IN)?;
    is_of_keel(&found)?;
    door::is_seen(setup)?;
    let is_new = !setup.install(&PACKAGES)?.is_empty();
    if is_new && !door::is_active(setup, door::SOCKET)? {
        setup.service(&SSH)?;
    }
    let proof = match is_new && setup.is_check() {
        true => None,
        false => Some(proven(setup, &found, &people, &shells)?),
    };
    setup.go_on()?;
    groups(setup, &people, &shells)?;
    for folder in FOLDERS {
        setup.own_folder(folder, PASSABLE)?;
    }
    let is_written = setup.write(&found, TEXT.as_bytes(), PLAIN, Some(&SSH))?;
    setup.own_file(DROP_IN, PLAIN)?;
    match &proof {
        None => setup.refresh(&SSH)?,
        Some(Proof { door, before, open }) => {
            if !setup.is_check()
                && let Err(fault) = before.is_kept(setup, &people, &shells, true)
            {
                if is_written {
                    setup.restore(&found, TEXT.as_bytes())?;
                }
                return Err(withdrawn(setup, door, before, fault)?);
            }
            if let Some(open) = open {
                open.reread(setup, &before.root.join(", "))?;
            }
        }
    }
    if let Some((found, after)) = &allowed.added {
        if !setup.is_check() {
            setup.say(&format!(
                "==> keep {POLICY} as it was in {KEPT_POLICY} and add the class {CLASS} to it"
            ));
            setup.keep(found, KEPT_POLICY)?;
        }
        setup.write(found, after.as_bytes(), PLAIN, Some(&AGENT))?;
    }
    setup.refresh(&AGENT)?;
    match setup.is_check() {
        true => Ok(()),
        false => tell_of_sessions(setup, &people),
    }
}

fn is_of_keel(found: &Found) -> Result<(), Fault> {
    let is_ours = |content: &[u8]| {
        let mut texts = [TEXT].into_iter().chain(EARLIER_TEXTS);
        texts.any(|text| text.as_bytes() == content)
    };
    match found.content().is_none_or(is_ours) {
        true => Ok(()),
        false => Err(Fault::refused(
            "own_drop_in",
            format!(
                "somebody has changed {DROP_IN}, and the setup does not write over the lines of somebody else. Move them to another file of /etc/ssh/sshd_config.d, remove {DROP_IN} and run the setup again, which writes it anew"
            ),
        )),
    }
}

fn proven(
    setup: &mut Setup<'_>,
    found: &Found,
    people: &People,
    shells: &BTreeSet<String>,
) -> Result<Proof, Fault> {
    let door = Door::find(setup)?;
    let before = Before::read(setup, people)?;
    if let Err(fault) = before.is_kept(setup, people, shells, false) {
        return Err(withdrawn(setup, &door, &before, fault)?);
    }
    let is_read = found.content() == Some(TEXT.as_bytes()) && !setup.is_stale(&SSH)?;
    let open = match is_read {
        true => None,
        false => Some(before.open(setup, &door)?),
    };
    if is_read && let Some(gap) = door.gap(setup, &before.listens)? {
        setup.say(&gap.note());
    }
    Ok(Proof { door, before, open })
}

fn withdrawn(
    setup: &mut Setup<'_>,
    door: &Door,
    before: &Before,
    fault: Fault,
) -> Result<Fault, Fault> {
    let found = setup.file(DROP_IN)?;
    let (key, detail) = match fault {
        Fault::Refused { key, detail }
            if [CHANGES_OTHERS, REFUSED].contains(&key) && found.content().is_some() =>
        {
            (key, detail)
        }
        _ => return Ok(fault),
    };
    let open = match before.opened(setup, door) {
        Ok(open) => open,
        Err(why) => {
            return Ok(Fault::refused(
                key,
                format!(
                    "{detail}. The rules an earlier setup has left in {DROP_IN} stay there for now, for sshd would have to read its files again without them: {why}"
                ),
            ));
        }
    };
    setup.give_way();
    setup.withdraw(&found, &SSH)?;
    open.reread(setup, &before.root.join(", "))?;
    let end = match setup.is_check() {
        true => "are still there, and the setup takes them away",
        false => {
            "are taken away, so the accounts of the panel log in the way the rest of the files of sshd allows"
        }
    };
    Ok(Fault::refused(
        key,
        format!("{detail}. The rules an earlier setup has left in {DROP_IN} {end}"),
    ))
}

impl Allowed {
    fn read(setup: &Setup<'_>) -> Result<Self, Fault> {
        let refused = |key: &'static str, why: String| {
            Fault::refused(
                key,
                format!("{POLICY} is not read; put it right and run the setup again: {why}"),
            )
        };
        let found = setup.file(POLICY)?;
        let text = found.content().ok_or_else(|| {
            Fault::refused(
                "policy",
                format!("{POLICY} is not there, and it says which accounts are of the panel; install keel first"),
            )
        })?;
        let text =
            std::str::from_utf8(text).map_err(|error| refused("policy", error.to_string()))?;
        let policy = loaded(setup, text)?.map_err(|why| refused("policy", why))?;
        let range = policy.uids().ok_or_else(|| {
            Fault::refused(
                "no_uid_range",
                format!("{POLICY} names no uid_range, so the setup cannot tell the accounts of the panel from the others; add it and run the setup again"),
            )
        })?;
        let named = policy.class(PRODUCT, CLASS).map(is_shell_allowed);
        if let Some(is_shell_allowed) = named.transpose()? {
            return Ok(Self {
                policy,
                range,
                is_shell_allowed,
                added: None,
            });
        }
        let by_hand = || {
            Fault::refused(
                "policy_layout",
                format!(
                    "{POLICY} is not laid out the way this command can add to; put {CLASS}: {INSIDE} into the classes of the product {PRODUCT} by hand and run the setup again"
                ),
            )
        };
        let after = with_class(text, PRODUCT, CLASS, INSIDE).map_err(|unfit| match unfit {
            Unfit::Unread(why) => refused("policy", why.to_string()),
            Unfit::Taken(_) | Unfit::Layout => by_hand(),
        })?;
        let policy = loaded(setup, &after)?.map_err(|_| by_hand())?;
        let is_shell_allowed = is_shell_allowed(policy.class(PRODUCT, CLASS).ok_or_else(by_hand)?)?;
        Ok(Self {
            policy,
            range,
            is_shell_allowed,
            added: Some((found, after)),
        })
    }
}

fn is_shell_allowed(class: &Value) -> Result<bool, Fault> {
    let fields = class.as_object().filter(|fields| fields.len() == 1);
    match fields.and_then(|fields| fields.get("shell")?.as_str()) {
        Some("allow") => Ok(true),
        Some("refuse") => Ok(false),
        _ => Err(Fault::refused(
            "section",
            format!(
                "the class {CLASS} of the product {PRODUCT} in {POLICY} is not read; it names shell: allow or shell: refuse and nothing else"
            ),
        )),
    }
}

fn loaded(setup: &Setup<'_>, text: &str) -> Result<Result<Policy, String>, Fault> {
    let trial = setup.trial(text)?;
    Ok(Policy::load(trial.path()).map_err(|error| error.to_string()))
}

fn shells_of(
    setup: &mut Setup<'_>,
    people: &People,
    allowed: &Allowed,
    kept: Option<&Kept>,
) -> Result<BTreeSet<String>, Fault> {
    let able: BTreeSet<String> = people
        .clients()
        .filter(|client| client.has_shell)
        .map(|client| client.name.clone())
        .collect();
    let is_allowed = allowed.is_shell_allowed;
    let was_finished = allowed.added.is_none();
    let has = |name: &&String| people.is_member(SHELL, name);
    let Some(kept) = kept else {
        let is_undecided = |name: &&String| {
            !was_finished
                || match has(name) {
                    true => !is_allowed,
                    false => !people.is_member(CLIENTS, name),
                }
        };
        let undecided: Vec<&str> = able
            .iter()
            .filter(is_undecided)
            .map(String::as_str)
            .collect();
        if undecided.is_empty() {
            let wanted = able.iter().filter(has).cloned().collect();
            tell(setup, &wanted, &wanted);
            return Ok(wanted);
        }
        let ways = match is_allowed {
            true => {
                "with --keep-shell all, --keep-shell none or --keep-shell and their names with a comma between"
            }
            false => {
                "with --keep-shell none, the only answer the class access of agent.yaml allows"
            }
        };
        return Err(Fault::refused(
            "shells_undecided",
            format!(
                "accounts of the panel have a shell now, and the setup does not take it away or leave it without an answer: {}. Run keel panel setup ssh {ways}",
                listed(&undecided)
            ),
        ));
    };
    let before: BTreeSet<String> = match was_finished {
        true => able.iter().filter(has).cloned().collect(),
        false => BTreeSet::new(),
    };
    let wanted = match kept {
        Kept::All => able.clone(),
        Kept::Nobody => BTreeSet::new(),
        Kept::Named(names) => {
            let unknown: Vec<&str> = names.difference(&able).map(String::as_str).collect();
            if !unknown.is_empty() {
                return Err(Fault::refused(
                    "unknown_accounts",
                    format!(
                        "--keep-shell names what is not an account of the panel with a shell: {}",
                        listed(&unknown)
                    ),
                ));
            }
            names | &before
        }
    };
    if !is_allowed && *kept != Kept::Nobody {
        return Err(Fault::refused(
            "shell_refused",
            format!(
                "the class {CLASS} in {POLICY} says shell: refuse, so --keep-shell none is the only answer the setup takes"
            ),
        ));
    }
    let is_open = |name: &&String| !was_finished || has(name) || !people.is_member(CLIENTS, name);
    let open = able.iter().filter(is_open).cloned().collect();
    tell(setup, &open, &wanted);
    Ok(wanted)
}

fn tell(setup: &mut Setup<'_>, before: &BTreeSet<String>, wanted: &BTreeSet<String>) {
    for (what, names) in [
        ("get a shell over SSH", wanted - before),
        ("keep their shell over SSH", wanted & before),
        ("lose their shell over SSH", before - wanted),
    ] {
        if !names.is_empty() {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            setup.say(&format!("these accounts {what}: {}", names.join(", ")));
        }
    }
    if !wanted.is_empty() {
        setup.say("the accounts with a shell log in by the keys of keel alone: over SSH their passwords and the keys in their ~/.ssh stop working");
    }
}

fn tell_of_sessions(setup: &mut Setup<'_>, people: &People) -> Result<(), Fault> {
    let open = sessions::open_of(setup, people)?;
    if open.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = open.iter().map(|client| client.name.as_str()).collect();
    let numbers: Vec<String> = open
        .iter()
        .map(|client| client.number.to_string())
        .collect();
    setup.say(&format!(
        "note: these accounts of the panel have sessions of SSH open: {}. A session that began before the rules keeps its former access, the ports it forwards too, until it ends. This ends all sessions of these accounts: pkill -x -u {} 'sshd|sshd-session'",
        names.join(", "),
        numbers.join(",")
    ));
    Ok(())
}

fn listed(names: &[&str]) -> String {
    let shown = names[..names.len().min(NAMED)].join(", ");
    match names.len().saturating_sub(NAMED) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

fn groups(setup: &mut Setup<'_>, people: &People, shells: &BTreeSet<String>) -> Result<(), Fault> {
    let clients: BTreeSet<&str> = people
        .clients()
        .map(|client| client.name.as_str())
        .collect();
    let shells: BTreeSet<&str> = shells.iter().map(String::as_str).collect();
    for (group, wanted) in [(SHELL, shells), (CLIENTS, clients)] {
        let now = people.members(group);
        if now.is_none() && setup.plan(&format!("make the group {group}")) {
            setup.done(GROUPADD, &["--system", group], FOR_A_CHANGE)?;
        }
        let now: BTreeSet<&str> = now.unwrap_or_default().iter().map(String::as_str).collect();
        if now == wanted {
            continue;
        }
        let what = format!("set the members of the group {group}: {}", wanted.len());
        if !setup.plan(&what) {
            continue;
        }
        if wanted.is_empty() {
            for name in now {
                setup.done(GPASSWD, &["-d", name, group], FOR_A_CHANGE)?;
            }
            continue;
        }
        let members: Vec<&str> = wanted.into_iter().collect();
        setup.done(GPASSWD, &["-M", &members.join(","), group], FOR_A_CHANGE)?;
    }
    Ok(())
}

impl Before {
    fn read(setup: &mut Setup<'_>, people: &People) -> Result<Self, Fault> {
        let config = Config::read(setup)?;
        let without = Trial::of(setup, None)?;
        if let Err(fault) = accepted(setup, None)
            && (setup.look(DROP_IN)?.is_none() || accepted(setup, Some(&without)).is_err())
        {
            return Err(fault);
        }
        let usual = Connection::usual().of(CLIENTS);
        let listens = answer_of(setup, Some(&without), &usual)?;
        let session = Session::own(setup)?;
        let is_root_in = session.as_ref().is_some_and(|session| session.is_of_root);
        let session = session.and_then(|session| session.connection);
        let connection = session.clone().unwrap_or_else(Connection::usual);
        let root = answer_of(setup, Some(&without), &connection.of(ROOT))?;
        let keeps_root_out = match is_root_in {
            true => keeps_root_out(&root, &people.groups_by_name(ROOT), session.as_ref()),
            false => None,
        };
        let root = root.lines().filter(|line| {
            let keyword = line.split(' ').next();
            keyword.is_some_and(|keyword| OF_ROOT.contains(&keyword))
        });
        let root = root.map(str::to_owned).collect();
        is_open(setup, &config, &without, people)?;
        let mut others = Vec::new();
        for connection in &config.connections {
            for name in people.others() {
                let asked = connection.of(name);
                let answer = answer_of(setup, Some(&without), &asked)?;
                others.push((asked, answer));
            }
        }
        Ok(Self {
            config,
            listens,
            root,
            keeps_root_out,
            others,
        })
    }

    fn open(&self, setup: &Setup<'_>, door: &Door) -> Result<Open, Fault> {
        if let Some(keyword) = self.keeps_root_out {
            let said = self.root.iter().map(String::as_str);
            let said = said.filter(|line| line.split(' ').next() == Some(keyword));
            return Err(Fault::refused(
                "ssh_root",
                format!(
                    "the files of sshd say {}, which keeps root out or may do so, and this is a session of root over SSH: the sshd that runs may not have read that, and then root could not log in any more after {}, by which the setup makes sshd read its files again. If root needs to log in, put that right in {} and the files it includes and run the setup again. If root is to stay out, log in as a user of your own and run the setup with sudo",
                    listed(&said.collect::<Vec<_>>()),
                    door.turn(),
                    config::CONFIG
                ),
            ));
        }
        door.open(setup, &self.listens)
    }

    fn opened(&self, setup: &Setup<'_>, door: &Door) -> Result<Open, String> {
        match door.gap(setup, &self.listens) {
            Ok(None) => self.open(setup, door).map_err(|fault| fault.to_string()),
            Ok(Some(gap)) => Err(gap.reason()),
            Err(fault) => Err(fault.to_string()),
        }
    }

    fn is_kept(
        &self,
        setup: &Setup<'_>,
        people: &People,
        shells: &BTreeSet<String>,
        is_in_place: bool,
    ) -> Result<(), Fault> {
        let trial = |ours: &str| match is_in_place {
            true => Ok(None),
            false => Trial::of(setup, Some(ours)).map(Some),
        };
        let with = trial(TEXT)?;
        accepted(setup, with.as_ref())?;
        for (asked, before) in &self.others {
            let after = answer_of(setup, with.as_ref(), asked)?;
            if after == *before {
                continue;
            }
            let mut lines = before.lines().zip(after.lines());
            let other = lines.find(|(before, after)| before != after);
            let keyword = other.and_then(|(before, _)| before.split_whitespace().next());
            return Err(Fault::refused(
                CHANGES_OTHERS,
                format!(
                    "the rules of keel would change how sshd treats somebody who is not an account of the panel ({asked}, {}), so the setup does not leave them in place",
                    keyword.unwrap_or("the number of the settings")
                ),
            ));
        }
        for has_shell in [false, true] {
            let ours = ours(has_shell);
            let with = trial(&for_everybody(has_shell))?;
            let alike = people
                .clients()
                .filter(|client| shells.contains(&client.name) == has_shell);
            let mut names: Vec<&str> = alike.map(|client| client.name.as_str()).collect();
            if !is_in_place && people.clients().next().is_none() {
                names.push(CLIENTS);
            }
            if !self.config.tells_accounts_apart {
                names.truncate(1);
            }
            for name in names {
                for connection in &self.config.connections {
                    self.is_ruled(setup, with.as_ref(), name, connection, &ours)?;
                }
            }
        }
        Ok(())
    }

    fn is_ruled(
        &self,
        setup: &Setup<'_>,
        with: Option<&Trial>,
        name: &str,
        connection: &Connection,
        ours: &[(String, String)],
    ) -> Result<(), Fault> {
        let answer = answer_of(setup, with, &connection.of(name))?;
        let is_said = |line: &str| answer.lines().any(|said| said == line);
        let mut ours = ours.iter();
        match ours.find(|(keyword, value)| !is_said(&format!("{keyword} {value}"))) {
            None => Ok(()),
            Some((keyword, _)) => Err(Fault::refused(
                "ssh_closed",
                format!(
                    "sshd does not treat the account {name} by the rules of keel: {} comes before them. Take that line out or keep {name} out of its Match, and run the setup again",
                    self.config.place_of(keyword, true)
                ),
            )),
        }
    }
}

fn for_everybody(has_shell: bool) -> String {
    let shell = match has_shell {
        true => "Match all",
        false => "Match User !*",
    };
    TEXT.replace(&format!("Match Group {SHELL}"), shell)
        .replace(&format!("Match Group {CLIENTS}"), "Match all")
}

fn ours(has_shell: bool) -> Vec<(String, String)> {
    let mut ours: Vec<(String, String)> = Vec::new();
    let mut is_met = false;
    for (keyword, value) in TEXT.lines().filter_map(|line| line.trim().split_once(' ')) {
        if keyword == "Match" {
            let group = value.strip_prefix("Group ");
            is_met = group == Some(CLIENTS) || (has_shell && group == Some(SHELL));
            continue;
        }
        let keyword = keyword.to_ascii_lowercase();
        if is_met && ours.iter().all(|(known, _)| *known != keyword) {
            ours.push((keyword, value.to_owned()));
        }
    }
    ours
}

fn is_open(
    setup: &mut Setup<'_>,
    config: &Config,
    without: &Trial,
    people: &People,
) -> Result<(), Fault> {
    let usual = &config.connections[0];
    let mut answer = answer_of(setup, Some(without), &usual.of(CLIENTS))?;
    let (mut closed, mut number) = (Vec::new(), 0);
    for (index, client) in people.clients().enumerate() {
        if index == 0 || config.tells_accounts_apart {
            answer = answer_of(setup, Some(without), &usual.of(&client.name))?;
        }
        let mut groups = people.groups(client);
        groups.push(CLIENTS);
        number += 1;
        let list = shut_by(&answer, &client.name, &groups, is_likely_from);
        closed.extend(list.map(|list| (&*client.name, list)));
    }
    if number == 0 {
        let list = shut_by(&answer, CLIENTS, &[CLIENTS], is_likely_from);
        closed.extend(list.map(|list| (CLIENTS, list)));
    }
    let Some((_, list)) = closed.first() else {
        return Ok(());
    };
    let place = config.place_of(list, false);
    if closed.len() >= number {
        return Err(Fault::refused(
            "ssh_closed",
            format!(
                "sshd lets in no account of the panel: {place}. The setup does not touch that line; let the group {CLIENTS} in there and run the setup again"
            ),
        ));
    }
    let names: Vec<&str> = closed.iter().map(|(name, _)| *name).collect();
    setup.say(&format!(
        "note: {place} keeps these accounts of the panel out of SSH: {}",
        listed(&names)
    ));
    Ok(())
}

fn keeps_root_out(
    answer: &str,
    groups: &[&str],
    session: Option<&Connection>,
) -> Option<&'static str> {
    let is_no = |line: &str| line.split_once(' ') == Some((ROOT_LOGIN, "no"));
    if answer.lines().any(is_no) {
        return Some(ROOT_LOGIN);
    }
    shut_by(answer, ROOT, groups, |place, is_allowed| {
        let is_from = session.and_then(|session| session.is_from(place));
        is_from.unwrap_or(!is_allowed)
    })
}

fn is_likely_from(place: &str, is_allowed: bool) -> bool {
    is_allowed || place == "*"
}

fn shut_by(
    answer: &str,
    name: &str,
    groups: &[&str],
    is_from: impl Fn(&str, bool) -> bool,
) -> Option<&'static str> {
    let listed = |list: &'static str| {
        let lines = answer
            .lines()
            .filter_map(move |line| line.strip_prefix(list));
        let lines = lines.filter(|rest| rest.starts_with(' '));
        lines.flat_map(str::split_whitespace).collect::<Vec<_>>()
    };
    let is_met = |pattern: &str, text: &str| fits(pattern.as_bytes(), text.as_bytes());
    let is_user = |pattern: &&str, is_allowed: bool| match pattern.rsplit_once('@') {
        Some((user, place)) => is_met(user, name) && is_from(place, is_allowed),
        None => is_met(pattern, name),
    };
    let is_group = |pattern: &&str| groups.iter().any(|group| is_met(pattern, group));
    if listed("denyusers")
        .iter()
        .any(|pattern| is_user(pattern, false))
    {
        return Some("denyusers");
    }
    let users = listed("allowusers");
    if !users.is_empty() && !users.iter().any(|pattern| is_user(pattern, true)) {
        return Some("allowusers");
    }
    if listed("denygroups").iter().any(is_group) {
        return Some("denygroups");
    }
    let allowed = listed("allowgroups");
    (!allowed.is_empty() && !allowed.iter().any(is_group)).then_some("allowgroups")
}

fn accepted(setup: &Setup<'_>, trial: Option<&Trial>) -> Result<(), Fault> {
    asked(setup, trial, &["-t"]).map(drop)
}

fn answer_of(setup: &Setup<'_>, trial: Option<&Trial>, connection: &str) -> Result<String, Fault> {
    asked(setup, trial, &["-T", "-C", connection])
}

fn asked(setup: &Setup<'_>, trial: Option<&Trial>, args: &[&str]) -> Result<String, Fault> {
    let mut args = args.to_vec();
    args.extend(trial.iter().flat_map(|trial| ["-f", trial.path()]));
    match setup.ask(SSHD, &args, FOR_A_QUESTION)?.whole() {
        Ok(answer) => Ok(answer.out),
        Err(Fault::Failed { message, .. }) => Err(Fault::refused(
            REFUSED,
            format!("sshd does not accept its files, so it is not made to read them: {message}"),
        )),
        Err(fault) => Err(fault),
    }
}
