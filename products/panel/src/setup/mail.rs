mod certificate;
mod master_cf;
mod signer;
mod submission;
mod webmail;

use std::time::Duration;

use keel::setup::{BY_NAME_ALONE, Fault, Found, Package, Refresh, Rights, Service, Setup};
use keel_hosting_mail::wiring::{Line, MAIN_CF, MASTER_CF, POSTCONF, lines_of, value_of};

use self::certificate::PEM;
use self::signer::{RSPAMD, Signer};
use self::submission::Submission;
use self::webmail::Client;

const POSTFIX: &str = "postfix";
const DOVECOT: &str = "dovecot-core";
const POSTFIX_UNIT: Service = Service {
    unit: "postfix.service",
    refresh: Refresh::Reload,
};
const DOVECOT_UNIT: Service = Service {
    unit: "dovecot.service",
    refresh: Refresh::Restart,
};
const PACKAGES: [Package; 5] = [
    Package {
        name: POSTFIX,
        unit: Some(POSTFIX_UNIT.unit),
    },
    Package {
        name: DOVECOT,
        unit: Some(DOVECOT_UNIT.unit),
    },
    Package {
        name: "dovecot-imapd",
        unit: None,
    },
    Package {
        name: "dovecot-lmtpd",
        unit: None,
    },
    Package {
        name: RSPAMD,
        unit: None,
    },
];
const MAILER: &str = "mail-transport-agent";
const DOVECOT_NEEDED: (u32, u32) = (2, 4);

const USER: &str = "vmail";
const USERS: &str = "/etc/passwd";
const GROUPS: &str = "/etc/group";
const MAILNAME: &str = "/etc/mailname";
const HOSTNAME: &str = "/etc/hostname";
const MAPS: &str = "/etc/postfix/keel";
const PASSWORDS: &str = "/etc/dovecot/keel";
const MAILDIRS: &str = "/var/lib/keel-panel-mail";
const PASSWORD_FILE: &str = "/etc/dovecot/keel/keel-panel-passwd";
const DOVECOT_CONF: &str = "/etc/dovecot/dovecot.conf";
const DOVECOT_FOLDER: &str = "/etc/dovecot";
const DROP_INS: &str = "/etc/dovecot/conf.d";
const ALL_DROP_INS: &str = "conf.d/*.conf";
const OUR_DROP_INS: [&str; 2] = [
    "conf.d/90-keel-panel.conf",
    "conf.d/91-keel-panel-webmail.conf",
];
const DROP_IN: &str = "/etc/dovecot/conf.d/90-keel-panel.conf";
const WEBMAIL_DROP_IN: &str = "/etc/dovecot/conf.d/91-keel-panel-webmail.conf";
const VMAIL: Owner = Owner {
    name: USER,
    home: MAILDIRS,
    taken: "vmail_taken",
    work: "own the mailboxes",
};
const HISTORY: &str = "/var/log/apt/history.log";
const SYSTEM_MAIL: &str = "/var/mail";
const FIRST_PERSON: u32 = 1000;
const NOBODY: &str = "nobody";
const NAMED: usize = 20;
const FOLDERS: [(&str, Rights); 3] = [
    (
        MAPS,
        Rights {
            user: "root",
            group: "root",
            mode: 0o755,
        },
    ),
    (
        PASSWORDS,
        Rights {
            user: "root",
            group: "dovecot",
            mode: 0o750,
        },
    ),
    (
        MAILDIRS,
        Rights {
            user: USER,
            group: USER,
            mode: 0o700,
        },
    ),
];
const PLAIN: Rights = Rights {
    user: "root",
    group: "root",
    mode: 0o644,
};
const SECRET: Rights = Rights {
    user: "dovecot",
    group: "dovecot",
    mode: 0o640,
};

const APT_CACHE: &str = "apt-cache";
const DPKG_QUERY: &str = "dpkg-query";
const UNKNOWN_PACKAGE: i32 = 1;
const UCFQ: &str = "ucfq";
const DEBCONF: &str = "debconf-set-selections";
const USERADD: &str = "useradd";
const POSTMAP: &str = "postmap";
const POSTQUEUE: &str = "postqueue";
const DOVECONF: &str = "doveconf";
const FOR_A_QUESTION: Duration = Duration::from_secs(20);
const FOR_A_CHANGE: Duration = Duration::from_secs(60);

struct Owner {
    name: &'static str,
    home: &'static str,
    taken: &'static str,
    work: &'static str,
}

struct Change {
    file: &'static str,
    found: Found,
    after: Vec<u8>,
    service: &'static Service,
}

struct Map {
    file: &'static str,
    built: &'static str,
    table: &'static str,
}

const DOMAINS: Map = Map {
    file: "/etc/postfix/keel/keel-panel-domains",
    built: "/etc/postfix/keel/keel-panel-domains.db",
    table: "hash:/etc/postfix/keel/keel-panel-domains",
};
const MAILBOXES: Map = Map {
    file: "/etc/postfix/keel/keel-panel-mailboxes",
    built: "/etc/postfix/keel/keel-panel-mailboxes.db",
    table: "hash:/etc/postfix/keel/keel-panel-mailboxes",
};
const ALIASES: Map = Map {
    file: "/etc/postfix/keel/keel-panel-aliases",
    built: "/etc/postfix/keel/keel-panel-aliases.db",
    table: "hash:/etc/postfix/keel/keel-panel-aliases",
};

struct Setting {
    name: &'static str,
    standard: &'static str,
    ours: &'static str,
}

const ALIAS_MAPS: &str = "virtual_alias_maps";
const OLD_ALIAS_MAPS: &str = "virtual_maps";
const SETTINGS: [Setting; 4] = [
    Setting {
        name: "virtual_mailbox_domains",
        standard: "$virtual_mailbox_maps",
        ours: DOMAINS.table,
    },
    Setting {
        name: "virtual_mailbox_maps",
        standard: "",
        ours: MAILBOXES.table,
    },
    Setting {
        name: ALIAS_MAPS,
        standard: "$virtual_maps",
        ours: ALIASES.table,
    },
    Setting {
        name: "virtual_transport",
        standard: "virtual",
        ours: "lmtp:unix:private/dovecot-lmtp",
    },
];

const MESSAGE_SIZE: Setting = Setting {
    name: "message_size_limit",
    standard: "10240000",
    ours: "50000000",
};
const LARGER: u64 = 50_000_000;
const HOLDS_A_MESSAGE: [&str; 2] = ["mailbox_size_limit", "virtual_mailbox_limit"];
const DROP_IN_TEXT: &str = "mail_driver = maildir
mail_path = ~/Maildir
mail_inbox_path = ~/Maildir
mail_uid = vmail
mail_gid = vmail
passdb pam {
  skip = unauthenticated
}
passdb passwd-file {
  passwd_file_path = /etc/dovecot/keel/keel-panel-passwd
}
userdb passwd-file {
  passwd_file_path = /etc/dovecot/keel/keel-panel-passwd
}
mail_plugins {
  quota = yes
}
quota \"User quota\" {
  driver = count
}
auth_mechanisms {
  plain = yes
  login = yes
}
service auth {
  unix_listener /var/spool/postfix/private/keel-auth {
    mode = 0660
    user = postfix
    group = postfix
  }
}
namespace inbox {
  inbox = yes
  mailbox Drafts {
    special_use = \\Drafts
    auto = subscribe
  }
  mailbox Sent {
    special_use = \\Sent
    auto = subscribe
  }
  mailbox Junk {
    special_use = \\Junk
    auto = subscribe
  }
  mailbox Trash {
    special_use = \\Trash
    auto = subscribe
  }
  mailbox Archive {
    special_use = \\Archive
    auto = subscribe
  }
}
service lmtp {
  unix_listener /var/spool/postfix/private/dovecot-lmtp {
    mode = 0600
    user = postfix
    group = postfix
  }
}
protocol lmtp {
  auth_username_format = %{user | lower}
}
";
const DOVECOT_PAIR: &str = "ssl_server_cert_file = /etc/ssl/keel/keel-panel-mail.pem
ssl_server_key_file = /etc/ssl/keel/keel-panel-mail.pem
";

pub(super) fn steps(setup: &mut Setup<'_>) -> Result<(), Fault> {
    prepared(setup, cfg!(feature = "webmail"))
}

fn prepared(setup: &mut Setup<'_>, has_client: bool) -> Result<(), Fault> {
    if !setup.is_check() {
        signer::give_way(setup)?;
        setup.go_on()?;
    }
    let missing = setup.install_after(&PACKAGES, prepare)?;
    let mut planned = None;
    if setup.is_check() {
        planned = signer::give_way(setup)?;
        fits(setup, &missing)?;
    }
    let to_come: &[&str] = match setup.is_check() {
        true => &missing,
        false => &[],
    };
    let main = setup.file(MAIN_CF)?;
    if main.content().is_none() && !to_come.contains(&POSTFIX) {
        return Err(Fault::refused(
            "no_main_cf",
            format!(
                "postfix is installed and {MAIN_CF} is not there, so it has no configuration; write one, for example with dpkg-reconfigure postfix, and run the setup again"
            ),
        ));
    }
    let settings = lines_of(main.content().unwrap_or_default());
    let pointed = pointed(&settings)?;
    let has_postfix = !to_come.contains(&POSTFIX);
    let master = setup.file(MASTER_CF)?;
    let before = planned.or_else(|| master.content().map(<[u8]>::to_vec));
    let filter = signer::filter_of_the_server(setup)?;
    let mut submission = Submission::of(setup, before.as_deref(), filter.as_deref())?;
    let mut wired = submission.wired().to_vec();
    let mut signer = Signer::of(setup, has_postfix, &master, &mut wired)?;
    let drop_in = setup.file(DROP_IN)?;
    reads_drop_ins(setup, to_come, has_client)?;
    let has_dovecot = !to_come.contains(&DOVECOT);
    let drop_in_text = match has_dovecot && certificate::is_given_to_dovecot(setup)? {
        true => DROP_IN_TEXT.to_owned(),
        false => [DROP_IN_TEXT, DOVECOT_PAIR].concat(),
    };
    let client = match has_client {
        true => Client::of(setup, has_dovecot, submission.takes_letters())?,
        false => Client::Absent,
    };
    if setup.is_check() {
        rehearse(setup, to_come, &drop_in, &drop_in_text)?;
    }
    user(setup, &VMAIL)?;
    if signer.is_some() {
        user(setup, &signer::OWNER)?;
    }
    if client.wanted().is_some() {
        user(setup, &webmail::OWNER)?;
    }
    for (folder, rights) in FOLDERS {
        setup.own_folder(folder, rights)?;
    }
    for map in [DOMAINS, MAILBOXES, ALIASES] {
        build(setup, &map)?;
    }
    let passwords = setup.file(PASSWORD_FILE)?;
    if passwords.content().is_none() {
        setup.write(&passwords, b"", SECRET, None)?;
    }
    let pair = setup.file(PEM)?;
    let is_changed = pair.content().is_none()
        || drop_in.content() != Some(drop_in_text.as_bytes())
        || before.as_deref() != Some(submission.wired());
    submission.prepare(setup, is_changed)?;
    certificate::place(setup, &pair)?;
    let mut changes = match &mut signer {
        Some(signer) => signer.prepare(setup)?,
        None => Vec::new(),
    };
    if before.as_ref() != Some(&wired) {
        changes.push(Change {
            file: MASTER_CF,
            found: master,
            after: wired,
            service: &POSTFIX_UNIT,
        });
    }
    changes.push(Change {
        file: DROP_IN,
        found: drop_in,
        after: drop_in_text.into_bytes(),
        service: &DOVECOT_UNIT,
    });
    changes.push(Change {
        file: MAIN_CF,
        after: pointed,
        found: main,
        service: &POSTFIX_UNIT,
    });
    let mut written = Vec::new();
    for change in &changes {
        if setup.write(&change.found, &change.after, PLAIN, Some(change.service))? {
            written.push(change);
        }
    }
    if !setup.is_check()
        && let Err(refused) =
            accepted(setup, signer.is_some()).and_then(|()| submission.accepted(setup))
    {
        for change in written.into_iter().rev() {
            setup.say(&format!("==> put {} back as it was", change.file));
            setup.restore(&change.found, &change.after)?;
        }
        if let Some(signer) = &signer {
            signer.put_back(setup)?;
        }
        submission.put_back(setup)?;
        return Err(refused);
    }
    match client {
        Client::TurnedOff => webmail::make_way(setup)?,
        Client::Absent => webmail::withdraw(setup)?,
        Client::Wanted(_) => {}
    }
    let mut refused = None;
    if let Some(webmail) = client.wanted()
        && let Err(fault) = webmail.join(setup)
    {
        if setup.is_check() {
            return Err(fault);
        }
        refused = Some(fault);
    }
    let is_interrupted = setup.is_stale(&DOVECOT_UNIT)?;
    if let Err(fault) = setup.service(&DOVECOT_UNIT) {
        let is_taken_back = match client.wanted() {
            Some(webmail) if refused.is_none() && !setup.is_check() => webmail.take_back(setup)?,
            _ => false,
        };
        if !is_taken_back {
            return Err(fault);
        }
        setup.service(&DOVECOT_UNIT)?;
        refused = Some(fault);
    }
    setup.service(&POSTFIX_UNIT)?;
    if is_interrupted && !setup.is_check() && !setup.is_off(&POSTFIX_UNIT)? {
        try_the_queue_again(setup);
    }
    submission.finish(setup)?;
    match signer {
        Some(signer) => signer.turn_on(setup)?,
        None => signer::stand_aside(setup)?,
    }
    let is_on = match (refused, client) {
        (Some(fault), _) => Err(fault),
        (None, Client::Wanted(webmail)) => webmail.turn_on(setup),
        (None, Client::TurnedOff) => return webmail::stay_off(setup),
        (None, Client::Absent) => Ok(()),
    };
    is_on.map_err(|fault| match setup.is_check() {
        true => fault,
        false => Fault::refused(
            "webmail",
            format!("the mail is set up and works, its client in the browser is not: {fault}"),
        ),
    })
}

pub(super) fn before_packages(setup: &mut Setup<'_>) -> Result<(), Fault> {
    let mut missing = Vec::new();
    for package in [POSTFIX, DOVECOT, RSPAMD] {
        if is_absent(setup, package)? {
            missing.push(package);
        }
    }
    if missing.is_empty() || !setup.plan("prepare the server for the packages of the mail") {
        return Ok(());
    }
    prepare(setup, &missing)
}

fn prepare(setup: &mut Setup<'_>, missing: &[&'static str]) -> Result<(), Fault> {
    if missing.contains(&DOVECOT) {
        dovecot_fits(setup, false)?;
    }
    if missing.contains(&POSTFIX) && is_absent(setup, POSTFIX)? {
        answer_postfix(setup)?;
    }
    match missing.contains(&RSPAMD) && is_absent(setup, RSPAMD)? {
        true => signer::keep_the_stock_one_off(setup),
        false => Ok(()),
    }
}

fn try_the_queue_again(setup: &mut Setup<'_>) {
    if let Err(fault) = setup.done(POSTQUEUE, &["-f"], FOR_A_QUESTION) {
        setup.say(&format!(
            "a letter that came while dovecot was restarted waits some minutes for the next try of postfix: {fault}"
        ));
    }
}

fn answer_postfix(setup: &Setup<'_>) -> Result<(), Fault> {
    let answers = match setup.file(MAIN_CF)?.content() {
        Some(_) => "postfix postfix/main_mailer_type select No configuration\n".to_owned(),
        None => format!(
            "postfix postfix/main_mailer_type select Internet Site\npostfix postfix/mailname string {}\n",
            mailname(setup)?
        ),
    };
    let answers = setup.trial(&answers)?;
    let path = answers.path().to_string_lossy();
    setup.done(DEBCONF, &[&path], FOR_A_CHANGE)
}

fn is_absent(setup: &Setup<'_>, package: &str) -> Result<bool, Fault> {
    let args = ["-W", "-f=${db:Status-Status}", package];
    let answer = setup.ask(DPKG_QUERY, &args, FOR_A_QUESTION)?;
    if answer.status.code() == Some(UNKNOWN_PACKAGE) {
        return Ok(true);
    }
    let state = answer.whole()?.out;
    Ok(matches!(
        state.trim(),
        "" | "not-installed" | "config-files"
    ))
}

fn mailname(setup: &Setup<'_>) -> Result<String, Fault> {
    let first = |text: Option<String>| {
        let text = text.unwrap_or_default();
        text.split_whitespace().next().map(str::to_owned)
    };
    if let Some(name) = first(setup.text(MAILNAME)?) {
        return Ok(name);
    }
    let full = match setup.ask("hostname", &["--fqdn"], FOR_A_QUESTION) {
        Ok(answer) if answer.status.success() => first(Some(answer.out)),
        Ok(_) | Err(Fault::TooLong { .. }) => None,
        Err(fault) => return Err(fault),
    };
    if let Some(name) = full {
        return Ok(name);
    }
    Ok(first(setup.text(HOSTNAME)?).unwrap_or_else(|| "localhost".to_owned()))
}

fn fits(setup: &mut Setup<'_>, missing: &[&'static str]) -> Result<(), Fault> {
    if missing.contains(&POSTFIX)
        && let Some(other) = other_mailer(setup)?
    {
        return Err(Fault::refused(
            "other_mail_server",
            format!(
                "the package {other} is the mail server of this server, and postfix would replace it; remove {other} if nothing needs it and run the setup again"
            ),
        ));
    }
    dovecot_fits(setup, !missing.contains(&DOVECOT))?;
    match setup.file(DROP_IN)?.content() {
        Some(_) => Ok(()),
        None => serves_nobody(setup),
    }
}

fn serves_nobody(setup: &Setup<'_>) -> Result<(), Fault> {
    let own = own_files(setup)?;
    if !own.is_empty() {
        return Err(Fault::refused(
            "own_dovecot_conf",
            format!(
                "these files are not the unchanged ones of the packages of dovecot: {}. The mail they serve would no longer be found once dovecot reads the mailboxes of keel. If nothing needs this dovecot, keep a copy of the files, run apt-get purge {DOVECOT}, delete those of them that are left and run the setup again",
                listed(&own)
            ),
        ));
    }
    if is_absent(setup, DOVECOT)? || is_brought_by_keel(setup)? {
        return Ok(());
    }
    let mail = system_mail(setup)?;
    match mail.is_empty() {
        true => Ok(()),
        false => Err(Fault::refused(
            "system_mail",
            format!(
                "dovecot was on this server before keel and serves the mail of its users: {}. They would no longer find it over IMAP once dovecot reads the mailboxes of keel. If nobody reads it that way, move it to another place and run the setup again; else put the mail of keel on another server",
                listed(&mail)
            ),
        )),
    }
}

fn is_brought_by_keel(setup: &Setup<'_>) -> Result<bool, Fault> {
    let history = setup.text(HISTORY)?.unwrap_or_default();
    let is_named = |packages: &str| {
        let mut words = packages.split_whitespace();
        words.any(|word| word.split(':').next() == Some(DOVECOT))
    };
    let (mut is_keel, mut is_ours) = (false, false);
    for line in history.lines() {
        match line.split_once(": ") {
            Some(("Start-Date", _)) => is_keel = false,
            Some(("Commandline", command)) => {
                is_keel = command.split_whitespace().any(|word| word == BY_NAME_ALONE);
            }
            Some(("Install", packages)) if is_named(packages) => is_ours = is_keel,
            Some(("Remove" | "Purge", packages)) if is_named(packages) => is_ours = false,
            _ => {}
        }
    }
    Ok(is_ours)
}

fn own_files(setup: &Setup<'_>) -> Result<Vec<String>, Fault> {
    let is_main = |name: &str| matches!(name, "dovecot.conf" | "local.conf");
    let is_part = |name: &str| {
        !name.starts_with('.') && (name.ends_with(".conf") || name.ends_with(".conf.ext"))
    };
    let mut files = Vec::new();
    for name in setup.names(DOVECOT_FOLDER)? {
        if is_main(&name) {
            files.push(format!("{DOVECOT_FOLDER}/{name}"));
        }
    }
    for name in setup.names(DROP_INS)? {
        if is_part(&name) && !is_ours(&name) {
            files.push(format!("{DROP_INS}/{name}"));
        }
    }
    if files.is_empty() {
        return Ok(files);
    }
    if !setup.has(UCFQ) {
        return Err(Fault::refused(
            "own_dovecot_conf",
            format!(
                "there is a configuration of dovecot in {DOVECOT_FOLDER}, and without the program {UCFQ} the setup cannot tell whether it is the unchanged one of the packages; run apt-get install ucf and the setup again"
            ),
        ));
    }
    let mut args = vec!["-w"];
    args.extend(files.iter().map(String::as_str));
    let known = setup.ask(UCFQ, &args, FOR_A_QUESTION)?.whole()?.out;
    files.retain(|file| !known.lines().any(|line| is_unchanged(line, file)));
    Ok(files)
}

fn is_unchanged(line: &str, file: &str) -> bool {
    let rest = line.strip_prefix(file);
    let rest = rest.and_then(|rest| rest.strip_prefix(':'));
    rest.and_then(|rest| rest.split(':').nth(2)) == Some("No")
}

fn system_mail(setup: &Setup<'_>) -> Result<Vec<String>, Fault> {
    let users = setup.text(USERS)?.unwrap_or_default();
    let mut mail = Vec::new();
    for line in users.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        let [name, _, number, _, _, home, ..] = fields[..] else {
            continue;
        };
        if name == NOBODY || !matches!(number.parse::<u32>(), Ok(FIRST_PERSON..)) {
            continue;
        }
        let inbox = format!("{SYSTEM_MAIL}/{name}");
        if setup.look(&inbox)?.is_some_and(|found| found.len() > 0) {
            mail.push(inbox);
        }
        let folders = format!("{}/mail", home.trim_end_matches('/'));
        if setup.look(&folders)?.is_some_and(|found| found.is_dir()) {
            mail.push(folders);
        }
    }
    Ok(mail)
}

fn listed(paths: &[String]) -> String {
    let named = &paths[..paths.len().min(NAMED)];
    match paths.len() - named.len() {
        0 => named.join(", "),
        more => format!("{} and {more} more", named.join(", ")),
    }
}

fn other_mailer(setup: &Setup<'_>) -> Result<Option<String>, Fault> {
    let format = "-f=${db:Status-Status}\\t${Package}\\t${Provides}\\n";
    let packages = setup
        .ask(DPKG_QUERY, &["-W", format], FOR_A_QUESTION)?
        .whole()?;
    let provides = |list: &str| {
        let mut names = list
            .split(',')
            .map(|name| name.split_whitespace().next().unwrap_or_default());
        names.any(|name| name == MAILER)
    };
    Ok(packages.out.lines().find_map(|line| {
        let mut fields = line.split('\t');
        let (state, package) = (fields.next()?, fields.next()?);
        let is_other = state == "installed" && provides(fields.next()?);
        is_other.then(|| package.to_owned())
    }))
}

fn dovecot_fits(setup: &mut Setup<'_>, is_installed: bool) -> Result<(), Fault> {
    let answer = setup
        .ask(APT_CACHE, &["policy", DOVECOT], FOR_A_QUESTION)?
        .whole()?;
    let label = match is_installed {
        true => "Installed:",
        false => "Candidate:",
    };
    let version = answer
        .out
        .lines()
        .find_map(|line| line.trim().strip_prefix(label))
        .map(str::trim)
        .filter(|version| !matches!(*version, "" | "(none)"));
    match version {
        Some(version) if release_of(version) >= Some(DOVECOT_NEEDED) => Ok(()),
        Some(version) => Err(Fault::refused(
            "old_dovecot",
            format!(
                "the mail of keel needs dovecot 2.4, that is Debian 13 or newer, and {DOVECOT} of this server is {version}; after a change of the package sources run apt-get update first"
            ),
        )),
        None if setup.is_check() => {
            setup.say(&format!(
                "the package lists do not name {DOVECOT} yet; the setup updates them before it installs anything"
            ));
            Ok(())
        }
        None => Err(Fault::refused(
            "no_dovecot",
            format!(
                "the package {DOVECOT} is not in the package sources of this server; nothing is installed"
            ),
        )),
    }
}

fn release_of(version: &str) -> Option<(u32, u32)> {
    let (_, upstream) = version.split_once(':').unwrap_or(("", version));
    let mut numbers = upstream.split(|c: char| !c.is_ascii_digit());
    Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
}

fn reads_drop_ins(setup: &Setup<'_>, to_come: &[&str], has_client: bool) -> Result<(), Fault> {
    let text = match setup.text(DOVECOT_CONF)? {
        None if to_come.contains(&DOVECOT) => return Ok(()),
        text => text.unwrap_or_default(),
    };
    let is_read = |ours: &str| {
        let mut files = text.lines().filter_map(included);
        files.any(|(_, file)| file == ALL_DROP_INS || file == ours)
    };
    let [mailboxes, client] = OUR_DROP_INS;
    match is_read(mailboxes) && (is_read(client) || !has_client) {
        true => Ok(()),
        false => Err(Fault::refused(
            "own_dovecot_conf",
            format!(
                "{DOVECOT_CONF} does not include conf.d/*.conf, so dovecot would not see the mailboxes of keel; the setup leaves the file as it is. Add this line to it and run the setup again: !include conf.d/*.conf"
            ),
        )),
    }
}

fn is_ours(drop_in: &str) -> bool {
    OUR_DROP_INS
        .iter()
        .any(|ours| ours.strip_prefix("conf.d/") == Some(drop_in))
}

fn included(line: &str) -> Option<(&str, &str)> {
    let mut words = line.split_whitespace();
    let verb = words.next()?;
    if !matches!(verb, "!include" | "!include_try") {
        return None;
    }
    let file = words.next()?;
    Some((verb, file.strip_prefix("/etc/dovecot/").unwrap_or(file)))
}

fn rehearse(setup: &Setup<'_>, to_come: &[&str], drop_in: &Found, ours: &str) -> Result<(), Fault> {
    let is_ours_or_absent = drop_in.content().is_none_or(|text| text == ours.as_bytes());
    if !to_come.contains(&DOVECOT) && is_ours_or_absent {
        dovecot_accepts(setup)?;
    }
    match to_come.contains(&POSTFIX) {
        true => Ok(()),
        false => accepts(setup, POSTCONF, &["-n"], "postfix_check"),
    }
}

fn accepted(setup: &Setup<'_>, has_signer: bool) -> Result<(), Fault> {
    dovecot_accepts(setup)?;
    accepts(setup, POSTFIX, &["check"], "postfix_check")?;
    let args = SETTINGS.map(|setting| setting.name);
    let read = setup.ask(POSTCONF, &args, FOR_A_QUESTION)?.whole()?;
    let lines = lines_of(read.out.as_bytes());
    let is_ours = |setting: &Setting| setting.is_ours(&value_of(&lines, setting.name));
    match SETTINGS.iter().all(is_ours) {
        true if has_signer => signer::accepted(setup),
        true => Ok(()),
        false => Err(Fault::refused(
            "postfix_check",
            format!("postfix does not read the settings of keel from {MAIN_CF}"),
        )),
    }
}

fn dovecot_accepts(setup: &Setup<'_>) -> Result<(), Fault> {
    accepts(setup, DOVECONF, &["-n"], "dovecot_check")
}

fn accepts(
    setup: &Setup<'_>,
    program: &'static str,
    args: &[&str],
    key: &'static str,
) -> Result<(), Fault> {
    answer_of(setup, program, args, key).map(drop)
}

fn answer_of(
    setup: &Setup<'_>,
    program: &'static str,
    args: &[&str],
    key: &'static str,
) -> Result<String, Fault> {
    let answer = setup.ask(program, args, FOR_A_CHANGE)?;
    let whole = answer.whole().map(|answer| answer.out);
    whole.map_err(|fault| match fault {
        Fault::Failed { message, .. } => Fault::refused(
            key,
            format!(
                "{program} {} refuses the configuration: {message}",
                args.join(" ")
            ),
        ),
        fault => fault,
    })
}

fn user(setup: &mut Setup<'_>, owner: &Owner) -> Result<(), Fault> {
    let name = owner.name;
    let has_group = line_of(setup, GROUPS, name)?.is_some();
    if let Some(line) = line_of(setup, USERS, name)? {
        let number = line.split(':').nth(2);
        let number = number.and_then(|id| id.parse::<u32>().ok());
        return match number {
            Some(1..) if has_group => Ok(()),
            _ => Err(Fault::refused(
                owner.taken,
                format!(
                    "the user {name} of {USERS} cannot {}: it needs a number other than 0 and the group {name} in {GROUPS}",
                    owner.work
                ),
            )),
        };
    }
    if !setup.plan(&format!("add the user {name}")) {
        return Ok(());
    }
    let mut args = vec![
        "--system",
        "--home-dir",
        owner.home,
        "--no-create-home",
        "--shell",
        "/usr/sbin/nologin",
    ];
    match has_group {
        true => args.extend(["--gid", name]),
        false => args.push("--user-group"),
    }
    args.push(name);
    setup.done(USERADD, &args, FOR_A_CHANGE)
}

fn line_of(setup: &Setup<'_>, file: &str, name: &str) -> Result<Option<String>, Fault> {
    let text = setup.text(file)?.unwrap_or_default();
    let mut lines = text.lines();
    let line = lines.find(|line| line.split(':').next() == Some(name));
    Ok(line.map(str::to_owned))
}

fn build(setup: &mut Setup<'_>, map: &Map) -> Result<(), Fault> {
    let source = setup.file(map.file)?;
    let built = setup.file(map.built)?;
    let is_new = source.content().is_none();
    if is_new {
        setup.write(&source, b"", PLAIN, None)?;
    }
    let is_built = built.content().is_some_and(|built| !built.is_empty());
    if (is_new || !is_built) && setup.plan(&format!("build {}", map.built)) {
        setup.done(POSTMAP, &[map.table], FOR_A_CHANGE)?;
    }
    Ok(())
}

impl Setting {
    fn is_ours(&self, value: &str) -> bool {
        let mut parts = value.split(|c: char| c == ',' || c.is_whitespace());
        parts.any(|part| part == self.ours)
    }

    fn is_free(&self, value: &str) -> bool {
        value.is_empty() || value == self.standard
    }
}

fn has_room_for_larger(lines: &[Line<'_>]) -> bool {
    let size = value_of(lines, MESSAGE_SIZE.name);
    let holds = |name: &&str| {
        let limit = value_of(lines, name);
        let limit_holds = |limit| limit == 0 || limit >= LARGER;
        limit.is_empty() || limit.parse::<u64>().is_ok_and(limit_holds)
    };
    MESSAGE_SIZE.is_free(&size) && HOLDS_A_MESSAGE.iter().all(holds)
}

fn pointed(lines: &[Line<'_>]) -> Result<Vec<u8>, Fault> {
    let (mut taken, mut left) = (Vec::new(), Vec::new());
    for setting in &SETTINGS {
        let value = value_of(lines, setting.name);
        if setting.is_ours(&value) {
            continue;
        }
        left.push(setting);
        if !setting.is_free(&value) {
            taken.push(setting.name);
        }
    }
    if left.iter().any(|setting| setting.name == ALIAS_MAPS)
        && !value_of(lines, OLD_ALIAS_MAPS).is_empty()
    {
        taken.push(OLD_ALIAS_MAPS);
    }
    if !taken.is_empty() {
        return Err(Fault::refused(
            "postfix_taken",
            format!(
                "{MAIN_CF} sets {} for other mailboxes than those of keel; the setup leaves the file as it is. If nothing needs them, remove these settings and run the setup again",
                taken.join(", ")
            ),
        ));
    }
    if has_room_for_larger(lines) {
        left.push(&MESSAGE_SIZE);
    }
    let mut after = Vec::new();
    for (name, line) in lines {
        if !left.iter().any(|setting| setting.name.as_bytes() == *name) {
            after.extend_from_slice(line);
        }
    }
    if !left.is_empty() && !matches!(after.last(), None | Some(b'\n')) {
        after.push(b'\n');
    }
    for setting in left {
        after.extend_from_slice(format!("{} = {}\n", setting.name, setting.ours).as_bytes());
    }
    Ok(after)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::{MutexGuard, PoisonError};

    use keel::sdk::serde_json::{self, Value, json};
    use keel::setup::Asked;

    use super::submission::{OWN as OWN_SENDS, READY as SENDS, SENDERS, SERVICES};
    use super::*;
    use crate::setup::tests::ONE_AT_A_TIME;

    const HERE: &str = "#!/bin/sh\nhere=${0%/usr/bin/*}\n";
    const PROGRAMS: [(&str, &str); 15] = [
        (
            "apt-get",
            r#"echo "apt-get $1" >>"$here/log"
[ "$1" = update ] && [ -e "$here/newer" ] && cat "$here/newer" >"$here/policy"
[ "$1" = install ] || exit 0
mkdir -p "$here/var/log/apt"
printf '\nStart-Date: 2026-12-28  10:00:00\nCommandline: /usr/bin/apt-get %s\nInstall: postfix:amd64 (3.10.5-1), dovecot-core:amd64 (1:2.4.1)\n' "$*" >>"$here/var/log/apt/history.log"
[ ! -e "$here/killed-early" ] || exit 1
printf 'postfix\ndovecot-core\ndovecot-imapd\ndovecot-lmtpd\nrspamd\n' >"$here/installed"
[ ! -e "$here/killed-late" ] || exit 1
mkdir -p "$here/etc/postfix" "$here/etc/dovecot/conf.d"
[ -e "$here/etc/postfix/main.cf" ] || echo 'myhostname = a' >"$here/etc/postfix/main.cf"
cp "$here/stock-master" "$here/etc/postfix/master.cf"
echo '!include conf.d/*.conf' >"$here/etc/dovecot/dovecot.conf"
for unit in postfix dovecot; do : >"$here/$unit.service.enabled"; : >"$here/$unit.service.active"; done
"#,
        ),
        (
            DPKG_QUERY,
            r#"[ $# -eq 3 ] || { [ ! -e "$here/mailers" ] || cat "$here/mailers"; exit 0; }
grep -qx "$3" "$here/installed" 2>/dev/null && echo installed || exit 1
"#,
        ),
        (
            "systemctl",
            r#"case $1 in
  is-enabled) [ -e "$here/$2.masked" ] && echo masked || { [ -e "$here/$2.enabled" ] && echo enabled || echo disabled; } ;;
  is-active) [ -e "$here/$2.active" ] && echo active || echo inactive ;;
  show) [ -e "$here/unread-units" ] && echo yes || echo no ;;
  *)
    echo "$1 $2" >>"$here/log"
    [ ! -e "$here/$1-fails" ] && [ ! -e "$here/$2.$1-fails" ] || { rm "$here/$2.active"; exit 1; }
    case $1 in
      enable) : >"$here/$2.enabled" ;;
      start) : >"$here/$2.active" ;;
      disable) rm "$here/$2.enabled" ;;
      stop) rm "$here/$2.active" ;;
      mask) : >"$here/$2.masked" ;;
      daemon-reload) rm "$here/unread-units" ;;
    esac
    ;;
esac
"#,
        ),
        (
            UCFQ,
            r#"[ "$1" = -w ] || exit 2
shift
for file; do
  case $file in
    */local.conf) echo "$file::Yes:" ;;
    *) grep -q mine "$here$file" && echo "$file:dovecot-core:Yes:Yes" || echo "$file:dovecot-core:Yes:No" ;;
  esac
done
"#,
        ),
        (APT_CACHE, "cat \"$here/policy\"\n"),
        (
            DEBCONF,
            "echo debconf >>\"$here/log\"\ncat \"$1\" >\"$here/answers\"\n",
        ),
        ("hostname", "echo mail.example.test\n"),
        (
            USERADD,
            r#"echo "useradd $*" >>"$here/log"
for name; do :; done
for file in passwd group; do
  line=$(sed -n "s/^root:/$name:/p" "$here/etc/$file")
  echo "$line" >>"$here/etc/$file"
done
"#,
        ),
        (
            POSTMAP,
            "echo \"postmap $1\" >>\"$here/log\"\necho built >\"$here${1#hash:}.db\"\n",
        ),
        (
            POSTQUEUE,
            "echo \"postqueue $1\" >>\"$here/log\"\n[ ! -e \"$here/queue-fails\" ] || exit 1\n",
        ),
        (
            DOVECONF,
            r#"[ ! -e "$here/bad-dovecot" ] || { echo "dovecot.conf: bad" >&2; exit 1; }
if [ "$*" = "-c $2 -f protocol=imap mail_max_userip_connections" ]; then
  ! grep -q "9[01]-keel-panel" "$2" || exit 1
  echo "mail_max_userip_connections = $(cat "$here/limit" 2>/dev/null || echo 10)"
  exit
fi
if [ "$1" = -c ]; then
  [ "$3 $4" = "ssl_server/cert_file ssl_server/key_file" ] || exit 0
  { cat "$2"; sed -n 's/^!include[_try]* //p' "$2" | while read -r file; do [ ! -e "$here$file" ] || cat "$here$file"; done; } \
    | awk '$1 ~ /(cert|key)_file$/ { sub("^ssl_server_", "", $1); print "ssl_server {\n  " $1 " = " $3 "\n}" }'
  exit
fi
[ ! -e "$here/late-dovecot" ] || [ ! -e "$here/etc/dovecot/conf.d/90-keel-panel.conf" ] || { echo "late" >&2; exit 1; }
[ ! -e "$here/late-webmail" ] || [ ! -e "$here/etc/dovecot/conf.d/91-keel-panel-webmail.conf" ] || { echo "late client" >&2; exit 1; }
[ ! -e "$here/late-entries" ] || ! grep -q mail_attribute "$here/etc/dovecot/conf.d/91-keel-panel-webmail.conf" || { echo "late entries" >&2; exit 1; }
"#,
        ),
        (
            "systemd-tmpfiles",
            r#"echo "systemd-tmpfiles $*" >>"$here/log"
[ ! -e "$here/tmpfiles-fails" ] || exit 1
mkdir -p "$here/run/keel-webmail" "$here/run/keel-mail"
"#,
        ),
        (
            POSTFIX,
            "[ ! -e \"$here/late-postfix\" ] || { echo late >&2; exit 1; }\n",
        ),
        (
            POSTCONF,
            r#"[ ! -e "$here/bad-postfix" ] || { echo "main.cf: bad" >&2; exit 1; }
if [ "$1" = -xP ]; then
  [ ! -e "$here/deaf-master" ] || exit 0
  sed -n -e 's|^  -o { \(.*\) }$|  -o \1|' -e 's|^\([^ #][^ ]*\) *\([a-z]*\) .*|\1/\2|p' -e 's|^  -v*o {* *\([a-z_]*\) *= *|  \1 = |p' \
    "$here/etc/postfix/master.cf" | while IFS= read -r line; do
    case $line in "  "*) printf '%s\n' "$service/${line#  }" ;; *) service=$line ;; esac
  done
  exit
fi
[ "$1" != -xh ] || { echo mail.example.test; exit; }
[ -e "$here/deaf-postfix" ] || cat "$here/etc/postfix/main.cf"
"#,
        ),
        (
            "runuser",
            r#"[ "$*" = "-u keel-mail-filter -- rspamadm configtest -s -c /etc/keel-mail-filter/rspamd.conf" ] || exit 2
[ ! -e "$here/late-filter" ] || { echo late >&2; exit 1; }
"#,
        ),
    ];
    const POLICY: &str =
        "dovecot-core:\n  Installed: 1:2.4.1+dfsg1-6\n  Candidate: 1:2.4.1+dfsg1-6\n";
    const FIRST: &str = "postfix\ndovecot-core\ndovecot-imapd\ndovecot-lmtpd\n";
    const STOCK_MASTER: &str = "pickup unix n - y 60 1 pickup\ncleanup unix n - y - 0 cleanup\n";
    const FILTER_CONF: &str = "/etc/keel-mail-filter/rspamd.conf";
    const READY: &str = "/etc/keel-mail-filter/ready";
    const OWN_FILTER: &str = "/etc/keel-mail-filter/own-filter";
    const SEAL: &str = "/etc/keel/mail-keys.key";
    const KEEL_POLICY: &str = "/etc/keel/agent.yaml";
    const KEEL_POLICY_TEXT: &str = include_str!("../../../../deploy/agent.yaml");
    const AGENT: &str = "keel-privileged.service";
    const FILTER: &str = "keel-mail-filter.service";
    const WEBMAIL: &str = "keel-webmail.service";
    const WEBMAIL_CONFIG: &str = "/etc/keel-webmail/config.yaml";
    const WEBMAIL_READY: &str = "/etc/keel-webmail/ready";
    const WEBMAIL_SENDS: &str = "/etc/keel-webmail/sends";
    const WEBMAIL_READS: &str = "/etc/keel-webmail/reads-only";
    const WEBMAIL_KEEPS: &str = "/etc/keel-webmail/keeps-entries";
    const WAY_OUT: &str = "/etc/systemd/system/keel-webmail-submit.socket";
    const WAY_OUT_ON: &str = "keel-webmail-submit.socket.active";
    const WEBMAIL_TURNED_OFF: &str = "/etc/keel-webmail/turned-off";
    const INSTALLER: &str = include_str!("../../../../deploy/install.sh");
    const TENTH: &str = "/etc/dovecot/conf.d/10-mail.conf";
    const INBOX: &str = "/var/mail/anna";
    const ANNA: &str =
        "nobody:x:65534:65534::/nonexistent:/bin/false\nanna:x:1000:1000::/home/anna:/bin/sh\n";
    const CHECK: Asked = Asked {
        check: true,
        json: false,
        turn_on: false,
    };
    const APPLY: Asked = Asked {
        check: false,
        ..CHECK
    };
    const TURN_ON: Asked = Asked {
        turn_on: true,
        ..APPLY
    };

    type Steps = fn(&mut Setup<'_>) -> Result<(), Fault>;

    struct Room {
        temporary: tempfile::TempDir,
        _alone: MutexGuard<'static, ()>,
    }

    impl Room {
        fn empty() -> Self {
            let room = Self {
                _alone: ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner),
                temporary: tempfile::tempdir().unwrap(),
            };
            fs::create_dir_all(room.path("run")).unwrap();
            fs::create_dir_all(room.path("var/lib")).unwrap();
            fs::create_dir_all(room.path("etc/ssl")).unwrap();
            for (name, script) in PROGRAMS {
                let path = format!("usr/bin/{name}");
                room.put(&path, &(HERE.to_owned() + script));
                fs::set_permissions(room.path(&path), Permissions::from_mode(0o755)).unwrap();
            }
            let ours = fs::metadata(room.path("run")).unwrap();
            let (uid, gid) = (ours.uid().max(1), ours.gid());
            let users = format!("root:x:{uid}:0\ndovecot:x:{uid}:0\n");
            room.put(USERS, &users);
            room.put(GROUPS, &format!("root:x:{gid}:\ndovecot:x:{gid}:\n"));
            room.put("policy", POLICY);
            room.put("stock-master", STOCK_MASTER);
            room.put(KEEL_POLICY, KEEL_POLICY_TEXT);
            fs::create_dir_all(room.path("etc/systemd/system")).unwrap();
            fs::create_dir_all(room.path("etc/tmpfiles.d")).unwrap();
            room
        }

        fn with_mail() -> Self {
            let room = Self::empty();
            room.put("installed", &(FIRST.to_owned() + "rspamd\n"));
            room.put(MAIN_CF, "myhostname = b\n");
            room.put(MASTER_CF, STOCK_MASTER);
            room.put(DOVECOT_CONF, "!include_try conf.d/*.conf\n");
            fs::create_dir(room.path("etc/dovecot/conf.d")).unwrap();
            for unit in [POSTFIX_UNIT.unit, DOVECOT_UNIT.unit] {
                room.put(&format!("{unit}.enabled"), "");
                room.put(&format!("{unit}.active"), "");
            }
            room
        }

        fn path(&self, path: &str) -> PathBuf {
            self.temporary.path().join(path.trim_start_matches('/'))
        }

        fn put(&self, path: &str, text: &str) {
            let path = self.path(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn add_anna(&self) {
            self.put(USERS, &(self.read(USERS) + ANNA));
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.path(path)).unwrap()
        }

        fn remove(&self, path: &str) {
            fs::remove_file(self.path(path)).unwrap();
        }

        fn leave_the_penalty(&self) -> PathBuf {
            let socket = self.path("run/dovecot/anvil-auth-penalty");
            fs::create_dir_all(socket.parent().unwrap()).unwrap();
            drop(UnixListener::bind(&socket).unwrap());
            socket
        }

        fn run(&self, asked: Asked) -> Result<Vec<String>, Fault> {
            self.run_by(steps, asked)
        }

        fn run_by(&self, steps: Steps, asked: Asked) -> Result<Vec<String>, Fault> {
            let mut said = Vec::new();
            let mut say = |line: &str| said.push(line.to_owned());
            Setup::new(self.temporary.path(), asked, &mut say).run(steps)?;
            Ok(said)
        }

        fn json(&self) -> Value {
            self.json_by(steps)
        }

        fn json_by(&self, steps: Steps) -> Value {
            let before = self.files();
            let mut say = |_: &str| {};
            let mut setup = Setup::new(self.temporary.path(), CHECK, &mut say);
            let answer = setup.answer(steps).unwrap();
            assert_eq!(self.files(), before);
            serde_json::from_str(&answer).unwrap()
        }

        fn files(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
            let (mut files, mut left) = (BTreeMap::new(), vec![self.path("")]);
            while let Some(folder) = left.pop() {
                for entry in fs::read_dir(folder).unwrap() {
                    let path = entry.unwrap().path();
                    let found = fs::symlink_metadata(&path).unwrap();
                    let mut bytes = Vec::new();
                    if path == self.path("run/keel-setup") {
                        continue;
                    } else if found.is_dir() {
                        left.push(path.clone());
                    } else if found.is_file() {
                        bytes = fs::read(&path).unwrap();
                    }
                    files.insert(path, (found.mode(), bytes));
                }
            }
            files
        }
    }

    #[test]
    fn an_empty_server_gets_the_mail_and_a_repeat_changes_nothing() {
        let room = Room::empty();
        assert_eq!(
            room.json(),
            json!({
                "found": [],
                "packages": ["postfix", "dovecot-core", "dovecot-imapd", "dovecot-lmtpd", "rspamd"],
                "changes": [
                    "install postfix dovecot-core dovecot-imapd dovecot-lmtpd rspamd",
                    "add the user vmail",
                    "add the user keel-mail-filter",
                    "add the user keel-webmail",
                    "make /etc/postfix/keel",
                    "make /etc/dovecot/keel",
                    "make /var/lib/keel-panel-mail",
                    "write /etc/postfix/keel/keel-panel-domains",
                    "build /etc/postfix/keel/keel-panel-domains.db",
                    "write /etc/postfix/keel/keel-panel-mailboxes",
                    "build /etc/postfix/keel/keel-panel-mailboxes.db",
                    "write /etc/postfix/keel/keel-panel-aliases",
                    "build /etc/postfix/keel/keel-panel-aliases.db",
                    "write /etc/dovecot/keel/keel-panel-passwd",
                    "write /etc/postfix/keel/keel-panel-senders",
                    "make /etc/ssl/keel",
                    "write /etc/ssl/keel/keel-panel-mail.pem",
                    "make /etc/keel-mail-filter",
                    "make /var/lib/keel-panel-dkim",
                    "make /var/lib/keel-mail-filter",
                    "write /etc/keel-mail-filter/rspamd.conf",
                    "write /etc/keel-mail-filter/sign.lua",
                    "write /etc/keel-mail-filter/origin",
                    "write /etc/keel-mail-filter/recipients",
                    "write /etc/systemd/system/keel-mail-filter.service",
                    "write /etc/postfix/master.cf",
                    "write /etc/dovecot/conf.d/90-keel-panel.conf",
                    "write /etc/postfix/main.cf",
                    "make /etc/keel-webmail",
                    "write /etc/keel-webmail/config.yaml",
                    "write /etc/systemd/system/keel-webmail.service",
                    "write /etc/tmpfiles.d/keel-webmail.conf",
                    "make /run/keel-webmail and /run/keel-mail",
                    "write /etc/systemd/system/keel-webmail-submit.service",
                    "write /etc/systemd/system/keel-webmail-submit.socket",
                    "write /etc/dovecot/conf.d/91-keel-panel-webmail.conf",
                    "enable dovecot.service",
                    "start dovecot.service",
                    "enable postfix.service",
                    "start postfix.service",
                    "write /etc/postfix/keel/submission-ready",
                    "write /etc/keel/mail-keys.key",
                    "enable keel-mail-filter.service",
                    "start keel-mail-filter.service",
                    "write /etc/keel-mail-filter/ready",
                    "enable keel-webmail-submit.socket",
                    "write /etc/keel-webmail/was-sending",
                    "start keel-webmail-submit.socket",
                    "enable keel-webmail.service",
                    "write /etc/keel-webmail/was-on",
                    "start keel-webmail.service",
                    "write /etc/keel-webmail/ready",
                    "write /etc/keel-webmail/sends",
                    "write /etc/keel-webmail/keeps-entries",
                ],
                "refusal": null,
            })
        );
        room.run(APPLY).unwrap();
        let log = "apt-get update
debconf
mask rspamd.service
apt-get install
useradd --system --home-dir /var/lib/keel-panel-mail --no-create-home --shell /usr/sbin/nologin --user-group vmail
useradd --system --home-dir /var/lib/keel-mail-filter --no-create-home --shell /usr/sbin/nologin --user-group keel-mail-filter
useradd --system --home-dir /var/lib/keel-webmail --no-create-home --shell /usr/sbin/nologin --user-group keel-webmail
postmap hash:/etc/postfix/keel/keel-panel-domains
postmap hash:/etc/postfix/keel/keel-panel-mailboxes
postmap hash:/etc/postfix/keel/keel-panel-aliases
systemd-tmpfiles --create /etc/tmpfiles.d/keel-webmail.conf
restart dovecot.service
reload postfix.service
postqueue -f
enable keel-mail-filter.service
start keel-mail-filter.service
enable keel-webmail-submit.socket
start keel-webmail-submit.socket
enable keel-webmail.service
start keel-webmail.service
";
        assert_eq!(room.read("log"), log);
        assert_eq!(
            room.read("answers"),
            "postfix postfix/main_mailer_type select Internet Site\npostfix postfix/mailname string mail.example.test\n"
        );
        for (path, mode) in [
            (MAPS, 0o755),
            (PASSWORDS, 0o750),
            (MAILDIRS, 0o700),
            (DOMAINS.file, 0o644),
            (PASSWORD_FILE, 0o640),
            (DROP_IN, 0o644),
            (FILTER_CONF, 0o644),
            (READY, 0o644),
            ("/var/lib/keel-panel-dkim", 0o750),
            ("/var/lib/keel-mail-filter", 0o700),
            (SEAL, 0o600),
            (SENDERS, 0o644),
            (PEM, 0o600),
            (SENDS, 0o644),
            (WEBMAIL_DROP_IN, 0o644),
            (WEBMAIL_CONFIG, 0o640),
            (WEBMAIL_READY, 0o644),
            (WEBMAIL_SENDS, 0o644),
            (WEBMAIL_KEEPS, 0o644),
            (WAY_OUT, 0o644),
        ] {
            let found = fs::metadata(room.path(path)).unwrap().mode();
            assert_eq!(found & 0o7777, mode, "{path}");
        }

        let seal = room.read(SEAL);
        let is_digit = |c: char| c.is_ascii_hexdigit();
        assert_eq!(
            (seal.len(), seal.trim_end().trim_matches(is_digit)),
            (65, "")
        );
        assert_eq!(room.read(KEEL_POLICY), KEEL_POLICY_TEXT);

        room.put(DOMAINS.file, "example.test OK\n");
        room.put(PASSWORD_FILE, "mailboxes of the panel");
        let before = room.files();
        for asked in [CHECK, APPLY, TURN_ON] {
            assert_eq!(room.run(asked).unwrap(), ["nothing to change"]);
        }
        assert_eq!(room.files(), before);
    }

    #[test]
    fn packages_the_agent_installs_after_the_answers_are_taken_for_those_of_keel() {
        let room = Room::empty();
        room.add_anna();
        room.put(INBOX, "a letter");
        let answer_first = || {
            let mut say = |_: &str| {};
            Setup::new(room.path(""), APPLY, &mut say).run(before_packages)
        };
        answer_first().unwrap();
        assert_eq!(room.read("log"), "debconf\nmask rspamd.service\n");
        assert!(room.read("answers").contains("mail.example.test"));

        let mut apt = Command::new(room.path("usr/bin/apt-get"));
        apt.args(["install", "-o", BY_NAME_ALONE]);
        assert!(apt.status().unwrap().success());
        room.put("log", "");
        answer_first().unwrap();
        assert_eq!(room.read("log"), "");
        assert_eq!(room.json()["refusal"], Value::Null);
        room.run(TURN_ON).unwrap();
        assert_eq!(room.run(CHECK).unwrap(), ["nothing to change"]);
    }

    #[test]
    fn the_dovecot_configuration_of_the_installer_is_the_same_to_a_byte() {
        let (_, text) = INSTALLER
            .split_once("cat >\"$PANEL_MAIL_DROP_IN\" <<CONF\n")
            .unwrap();
        let (text, _) = text.split_once("CONF\n").unwrap();
        let text = text
            .replace("$PANEL_MAIL_USER", USER)
            .replace("$PANEL_MAIL_PASSWD", PASSWORD_FILE);
        assert_eq!(text, DROP_IN_TEXT);
    }

    #[test]
    fn a_configuration_left_of_a_removed_postfix_is_kept() {
        let room = Room::empty();
        room.put(MAIN_CF, "relayhost = [relay.example.test]\n");
        room.run(APPLY).unwrap();
        assert_eq!(
            room.read("answers"),
            "postfix postfix/main_mailer_type select No configuration\n"
        );
        let main = room.read(MAIN_CF);
        assert!(main.starts_with("relayhost = [relay.example.test]\nvirtual_"));
    }

    #[test]
    fn an_old_dovecot_seen_after_the_update_of_the_lists_is_not_installed() {
        for (newer, key) in [
            ("  Candidate: 1:2.3.19.1+dfsg1-2\n", "old_dovecot"),
            ("  Candidate: (none)\n", "no_dovecot"),
        ] {
            let room = Room::empty();
            room.put("policy", "");
            room.put("newer", newer);
            assert_eq!(room.json()["refusal"], Value::Null);
            let refused = room.run(APPLY).unwrap_err();
            assert!(
                matches!(refused, Fault::Refused { key: found, .. } if found == key),
                "{refused:?}"
            );
            assert_eq!(room.read("log"), "apt-get update\n");
        }
    }

    #[test]
    fn what_was_switched_off_stays_off_until_it_is_turned_on() {
        let room = Room::with_mail();
        room.remove("postfix.service.enabled");
        room.remove("postfix.service.active");
        let turned = || {
            let log = room.read("log");
            let is_of_mail = |line: &&str| {
                line.contains(".service")
                    && ![FILTER, WEBMAIL].iter().any(|unit| line.contains(unit))
            };
            let lines = log.lines().filter(is_of_mail);
            lines.map(str::to_owned).collect::<Vec<_>>()
        };
        let said = room.run(APPLY).unwrap();
        let note = "postfix.service does not run and is left so";
        assert!(said.iter().any(|line| line.contains(note)), "{said:?}");
        assert_eq!(turned(), ["restart dovecot.service"]);
        room.run(TURN_ON).unwrap();
        assert_eq!(
            turned()[1..],
            ["enable postfix.service", "start postfix.service"]
        );
    }

    #[test]
    fn a_dovecot_that_did_not_come_back_is_started_by_the_repeat() {
        let room = Room::with_mail();
        room.put("restart-fails", "");
        room.put("start-fails", "");
        let failed = room.run(APPLY);
        assert!(matches!(failed, Err(Fault::Failed { .. })), "{failed:?}");
        assert!(!room.path("dovecot.service.active").exists());
        room.remove("start-fails");
        room.put("queue-fails", "");
        let said = room.run(APPLY).unwrap();
        let note = "a letter that came while dovecot was restarted waits";
        assert!(said.iter().any(|line| line.contains(note)), "{said:?}");
        assert!(room.path("dovecot.service.active").exists());
        let log = room.read("log");
        let end = "restart dovecot.service\nstart dovecot.service\nsystemd-tmpfiles --create /etc/tmpfiles.d/keel-webmail.conf\nstart dovecot.service\nreload postfix.service\npostqueue -f\nenable keel-mail-filter.service\nstart keel-mail-filter.service\nenable keel-webmail-submit.socket\nstart keel-webmail-submit.socket\nenable keel-webmail.service\nstart keel-webmail.service\n";
        assert!(log.ends_with(end), "{log}");
        assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);
    }

    #[test]
    fn what_cannot_be_prepared_is_refused_before_anything_changes() {
        type Case = (&'static str, &'static str, fn(&Room));
        let cases: [Case; 29] = [
            ("not_debian", "apt-get", |room| {
                room.remove("usr/bin/apt-get")
            }),
            ("other_mail_server", "exim4-daemon-light", |room| {
                room.remove("installed");
                room.put(
                    "mailers",
                    "installed\tbash\t\nconfig-files\tdma\tmail-transport-agent\ninstalled\texim4-daemon-light\tdefault-mta, mail-transport-agent\n",
                );
            }),
            ("old_dovecot", "2.3.19.1", |room| {
                room.put("policy", "  Installed: 1:2.3.19.1+dfsg1-2\n");
            }),
            ("no_main_cf", MAIN_CF, |room| room.remove(MAIN_CF)),
            ("not_plain", MAIN_CF, |room| {
                room.remove(MAIN_CF);
                symlink(room.path(GROUPS), room.path(MAIN_CF)).unwrap();
            }),
            ("postfix_taken", MAIN_CF, |room| {
                room.put(MAIN_CF, "virtual_alias_maps =\n  hash:/etc/a\n");
            }),
            ("postfix_taken", "virtual_mailbox_maps", |room| {
                room.remove("installed");
                room.put(MAIN_CF, "virtual_mailbox_maps = hash:/etc/a\n");
            }),
            ("postfix_taken", "sets virtual_maps", |room| {
                room.put(MAIN_CF, "virtual_maps = hash:/etc/a\n");
            }),
            ("own_milter", "no_header_body_checks", |room| {
                let own = "  -o receive_override_options=no_header_body_checks\n";
                room.put(
                    MASTER_CF,
                    &STOCK_MASTER.replacen('\n', &format!("\n{own}"), 1),
                );
            }),
            ("own_master_cf", MASTER_CF, |room| room.remove(MASTER_CF)),
            ("own_master_cf", MASTER_CF, |room| {
                room.remove(MASTER_CF);
                room.put(MAIN_CF, "header_checks = regexp:/etc/a\n");
            }),
            ("policy", KEEL_POLICY, |room| {
                room.put(KEEL_POLICY, "policy: [\n");
            }),
            ("policy_layout", "mail_signing: {}", |room| {
                room.put(KEEL_POLICY, "policy:\n  products: {}\n");
            }),
            ("mail_filter_taken", "keel-mail-filter", |room| {
                let users = room.read(USERS) + "keel-mail-filter:x:7:7\n";
                room.put(USERS, &users);
            }),
            ("webmail_taken", "keel-webmail", |room| {
                let users = room.read(USERS) + "keel-webmail:x:7:7\n";
                room.put(USERS, &users);
            }),
            ("own_dovecot_conf", TENTH, |room| room.put(TENTH, "mine")),
            ("own_dovecot_conf", TENTH, |room| {
                room.remove("installed");
                room.put(TENTH, "mine");
            }),
            ("own_dovecot_conf", "/etc/dovecot/local.conf", |room| {
                room.put("/etc/dovecot/local.conf", "");
            }),
            ("own_dovecot_conf", "apt-get install ucf", |room| {
                room.remove("usr/bin/ucfq");
            }),
            ("system_mail", INBOX, |room| {
                room.add_anna();
                room.put(INBOX, "From a");
            }),
            ("system_mail", "/home/anna/mail", |room| {
                room.add_anna();
                fs::create_dir_all(room.path("/home/anna/mail")).unwrap();
            }),
            ("own_dovecot_conf", "!include conf.d/*.conf", |room| {
                room.put(DROP_IN, "");
                room.put(DOVECOT_CONF, "# !include conf.d/*.conf\n");
            }),
            ("own_dovecot_conf", "!include conf.d/*.conf", |room| {
                room.put(DROP_IN, "");
                room.put(DOVECOT_CONF, "!include conf.d/90-keel-panel.conf\n");
            }),
            ("dovecot_check", "dovecot.conf: bad", |room| {
                room.put("bad-dovecot", "");
            }),
            ("postfix_check", "main.cf: bad", |room| {
                room.put("bad-postfix", "");
            }),
            ("vmail_taken", USERS, |room| {
                room.put(USERS, "root:x:0:0\nvmail:x:0:0\n");
                room.put(GROUPS, "root:x:0:\nvmail:x:0:\n");
            }),
            ("vmail_taken", GROUPS, |room| {
                room.put(USERS, "root:x:0:0\nvmail:x:7:7\n");
            }),
            ("not_a_folder", MAILDIRS, |room| room.put(MAILDIRS, "")),
            ("masked", "systemctl unmask dovecot.service", |room| {
                room.remove("installed");
                room.put("dovecot.service.masked", "");
            }),
        ];
        for (key, named, spoil) in cases {
            let room = Room::with_mail();
            spoil(&room);
            let before = room.files();
            let refused = room.run(APPLY).unwrap_err();
            assert!(refused.to_string().contains(named), "{refused}");
            assert_eq!(room.files(), before, "{key}");
            let answer = room.json();
            assert_eq!(answer["refusal"]["key"], key);
            assert_eq!(answer["packages"], json!([]));
        }
    }

    #[test]
    fn a_dovecot_that_serves_nobody_or_was_pointed_at_keel_before_is_taken() {
        let quiet = Room::with_mail();
        quiet.add_anna();
        quiet.put(INBOX, "");
        quiet.put("/var/mail/nobody", "From a");
        quiet.put("/var/mail/root", "From a");
        quiet.run(APPLY).unwrap();
        drop(quiet);

        let older = Room::with_mail();
        older.add_anna();
        older.put(INBOX, "From a");
        older.put(TENTH, "mine");
        older.put(DROP_IN, "older");
        older.run(APPLY).unwrap();
        assert_eq!(older.read(DROP_IN), [DROP_IN_TEXT, DOVECOT_PAIR].concat());
    }

    #[test]
    fn mail_of_users_does_not_stop_the_repeat_after_a_failure_of_our_own() {
        let room = Room::empty();
        room.add_anna();
        room.put(INBOX, "From a");
        room.put("late-postfix", "");
        let refused = room.run(APPLY);
        assert!(matches!(refused, Err(Fault::Refused { .. })), "{refused:?}");
        assert!(!room.path(DROP_IN).exists());
        room.remove("late-postfix");
        room.run(APPLY).unwrap();
        assert!(room.path(DROP_IN).exists());
    }

    #[test]
    fn a_dovecot_root_installs_after_a_run_of_keel_was_cut_short_is_not_taken_for_ours() {
        for (cut, is_by_hand, refusal) in [
            ("killed-late", false, Value::Null),
            ("killed-early", true, json!("system_mail")),
        ] {
            let room = Room::empty();
            room.add_anna();
            room.put(INBOX, "a letter");
            room.put(cut, "");
            let failed = room.run(APPLY);
            assert!(matches!(failed, Err(Fault::Failed { .. })), "{failed:?}");
            assert_eq!(room.path("installed").exists(), !is_by_hand);
            room.remove(cut);
            if is_by_hand {
                let mut apt = Command::new(room.path("usr/bin/apt-get"));
                assert!(apt.args(["install", DOVECOT]).status().unwrap().success());
            }
            room.put(DOVECOT_CONF, "!include conf.d/*.conf\n");
            room.put(MAIN_CF, "myhostname = a\n");
            room.put(MASTER_CF, STOCK_MASTER);
            assert_eq!(room.json()["refusal"]["key"], refusal, "{cut}");
        }
    }

    #[test]
    fn a_folder_of_keel_gets_its_owner_and_mode_back() {
        let room = Room::with_mail();
        let folder = room.path(MAILDIRS);
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(&folder, Permissions::from_mode(0o777)).unwrap();
        let said = room.run(APPLY).unwrap();
        let line = format!("==> set the owner and the mode of {MAILDIRS}");
        assert!(said.contains(&line), "{said:?}");
        assert_eq!(fs::metadata(&folder).unwrap().mode() & 0o7777, 0o700);
        assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);
    }

    #[test]
    fn a_configuration_refused_after_it_is_written_is_put_back() {
        for late in [
            "late-dovecot",
            "late-postfix",
            "deaf-postfix",
            "deaf-master",
            "late-filter",
        ] {
            let room = Room::with_mail();
            room.put(late, "");
            let refused = room.run(APPLY);
            assert!(matches!(refused, Err(Fault::Refused { .. })), "{refused:?}");
            assert_eq!(room.read(MAIN_CF), "myhostname = b\n", "{late}");
            assert_eq!(room.read(MASTER_CF), STOCK_MASTER, "{late}");
            for file in [DROP_IN, FILTER_CONF, SEAL] {
                assert!(!room.path(file).exists(), "{late} {file}");
            }
            assert!(!room.read("log").contains(".service"), "{late}");
        }

        let room = Room::with_mail();
        room.run(APPLY).unwrap();
        room.put(FILTER_CONF, "older");
        assert_eq!(
            room.json()["changes"],
            json!([
                "remove /etc/keel-mail-filter/ready",
                "write /etc/keel-mail-filter/rspamd.conf",
                "restart keel-mail-filter.service",
                "write /etc/keel-mail-filter/ready",
            ])
        );
        room.put("late-filter", "");
        let before = room.files();
        assert!(room.run(APPLY).is_err());
        assert_eq!(room.files(), before);
        assert!(room.path(READY).exists());
    }

    #[test]
    fn a_dovecot_that_does_not_take_the_client_goes_on_without_it() {
        for broken in ["late-webmail", "restart-fails", "tmpfiles-fails"] {
            let room = Room::with_mail();
            room.put(broken, "");
            let penalty = room.leave_the_penalty();
            let refused = room.run(APPLY).unwrap_err();
            assert_eq!(penalty.exists(), broken != "restart-fails", "{broken}");
            assert!(
                matches!(&refused, Fault::Refused { key: "webmail", detail } if detail.contains("the mail is set up")),
                "{broken}: {refused:?}"
            );
            assert!(room.path(DROP_IN).exists(), "{broken}");
            for file in [WEBMAIL_DROP_IN, WEBMAIL_READY, &format!("{WEBMAIL}.active")] {
                assert!(!room.path(file).exists(), "{broken}: {file}");
            }
            for done in [READY, SENDS, "dovecot.service.active"] {
                assert!(room.path(done).exists(), "{broken}: {done}");
            }
            room.remove(broken);
            room.run(APPLY).unwrap();
            assert!(room.path(WEBMAIL_READY).exists(), "{broken}");
            assert!(room.path(&format!("{WEBMAIL}.active")).exists(), "{broken}");
            let penalty = room.leave_the_penalty();
            assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);
            assert!(penalty.exists(), "dovecot is not restarted");
        }
    }

    #[test]
    fn a_client_that_was_turned_off_stays_off_and_dovecot_goes_on_without_its_file() {
        let (enabled, active) = (format!("{WEBMAIL}.enabled"), format!("{WEBMAIL}.active"));
        let (masked, broken) = (
            format!("{WEBMAIL}.masked"),
            format!("{WEBMAIL}.start-fails"),
        );
        let unit = "/etc/systemd/system/keel-webmail.service";
        for way in ["disabled", "masked", "disabled after a start that failed"] {
            let room = Room::with_mail();
            if way.ends_with("failed") {
                room.put(&broken, "");
                let refused = room.run(APPLY).unwrap_err();
                assert!(
                    matches!(&refused, Fault::Refused { key: "webmail", detail } if detail.contains("the mail is set up")),
                    "{refused:?}"
                );
                assert!(!room.path(WEBMAIL_READY).exists());
                room.remove(&broken);
            } else {
                room.run(APPLY).unwrap();
                room.remove(&active);
            }
            room.remove(&enabled);
            if way == "masked" {
                room.put(&masked, "");
                room.remove(unit);
                symlink("/dev/null", room.path(unit)).unwrap();
            }
            room.put("log", "");
            room.run(TURN_ON).unwrap();
            assert_eq!(
                room.read("log"),
                "restart dovecot.service\npostqueue -f\ndisable keel-webmail-submit.socket\nstop keel-webmail-submit.socket\n",
                "{way}"
            );
            for gone in [
                WEBMAIL_DROP_IN,
                WEBMAIL_READY,
                WEBMAIL_SENDS,
                WEBMAIL_KEEPS,
                WAY_OUT,
                WAY_OUT_ON,
                &enabled,
                &active,
            ] {
                assert!(!room.path(gone).exists(), "{way}: {gone}");
            }
            assert!(room.path(WEBMAIL_TURNED_OFF).exists(), "{way}");
            assert_eq!(room.json()["changes"], json!([]), "{way}");

            if way == "masked" {
                room.remove(&masked);
                room.remove(unit);
                room.run(TURN_ON).unwrap();
                assert!(!room.path(WEBMAIL_DROP_IN).exists(), "only unmasked");
            }
            room.put(&enabled, "");
            room.run(APPLY).unwrap();
            for back in [
                WEBMAIL_DROP_IN,
                WEBMAIL_READY,
                WEBMAIL_SENDS,
                WEBMAIL_KEEPS,
                WAY_OUT,
                WAY_OUT_ON,
                &active,
            ] {
                assert!(room.path(back).exists(), "{way}: {back}");
            }
            assert!(!room.path(WEBMAIL_TURNED_OFF).exists(), "{way}");
            assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);
        }
    }

    #[test]
    fn a_way_out_that_was_turned_off_stays_off_and_the_mailboxes_are_only_read() {
        let (enabled, masked) = (
            "keel-webmail-submit.socket.enabled",
            "keel-webmail-submit.socket.masked",
        );
        let client = [format!("{WEBMAIL}.enabled"), format!("{WEBMAIL}.active")];
        for way in ["disabled", "masked"] {
            let room = Room::with_mail();
            room.run(APPLY).unwrap();
            for state in [enabled, WAY_OUT_ON] {
                room.remove(state);
            }
            if way == "masked" {
                room.put(masked, "");
                room.remove(WAY_OUT);
                symlink("/dev/null", room.path(WAY_OUT)).unwrap();
            }
            room.put("log", "");
            let only_reads = || {
                for gone in [enabled, WAY_OUT_ON, WEBMAIL_SENDS] {
                    assert!(!room.path(gone).exists(), "{way}: {gone}");
                }
                for there in [WEBMAIL_READS, WEBMAIL_READY, SENDS, &client[1]] {
                    assert!(room.path(there).exists(), "{way}: {there}");
                }
                assert!(!room.read(WEBMAIL_CONFIG).contains("smtp_socket"), "{way}");
                assert_eq!(room.json()["changes"], json!([]), "{way}");
            };
            room.run(TURN_ON).unwrap();
            assert_eq!(room.read("log"), "restart keel-webmail.service\n", "{way}");
            only_reads();

            for state in &client {
                room.remove(state);
            }
            room.run(APPLY).unwrap();
            room.put(&client[0], "");
            room.run(APPLY).unwrap();
            only_reads();

            if way == "masked" {
                room.remove(masked);
                room.remove(WAY_OUT);
                room.run(TURN_ON).unwrap();
                only_reads();
            }
            room.put(enabled, "");
            room.run(APPLY).unwrap();
            for back in [WAY_OUT, WAY_OUT_ON, WEBMAIL_SENDS] {
                assert!(room.path(back).exists(), "{way}: {back}");
            }
            assert!(!room.path(WEBMAIL_READS).exists(), "{way}");
            assert!(room.read(WEBMAIL_CONFIG).contains("smtp_socket: "), "{way}");
            assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);
        }
    }

    #[test]
    fn a_release_without_the_client_gives_dovecot_its_penalty_back() {
        let room = Room::with_mail();
        room.run(APPLY).unwrap();
        room.put("log", "");
        let without: Steps = |setup| prepared(setup, false);
        assert_eq!(
            room.json_by(without)["changes"],
            json!([
                "remove /etc/keel-webmail/ready",
                "remove /etc/keel-webmail/sends",
                "remove /etc/keel-webmail/keeps-entries",
                "remove /etc/dovecot/conf.d/91-keel-panel-webmail.conf",
                "restart dovecot.service",
            ])
        );
        room.run_by(without, APPLY).unwrap();
        for gone in [WEBMAIL_DROP_IN, WEBMAIL_READY, WEBMAIL_SENDS, WEBMAIL_KEEPS] {
            assert!(!room.path(gone).exists(), "{gone}");
        }
        assert_eq!(room.read("log"), "restart dovecot.service\npostqueue -f\n");
        assert_eq!(room.run_by(without, APPLY).unwrap(), ["nothing to change"]);

        room.run(APPLY).unwrap();
        for back in [WEBMAIL_DROP_IN, WEBMAIL_READY, WEBMAIL_SENDS, WEBMAIL_KEEPS] {
            assert!(room.path(back).exists(), "{back}");
        }
    }

    #[test]
    fn a_server_whose_mail_has_no_client_gets_it_with_one_restart_of_dovecot() {
        let room = Room::with_mail();
        room.run(APPLY).unwrap();
        for folder in ["etc/keel-webmail", "run/keel-webmail", "run/keel-mail"] {
            fs::remove_dir_all(room.path(folder)).unwrap();
        }
        for file in [
            WEBMAIL_DROP_IN,
            "/etc/tmpfiles.d/keel-webmail.conf",
            "/etc/systemd/system/keel-webmail.service",
            &format!("{WEBMAIL}.enabled"),
            &format!("{WEBMAIL}.active"),
            "log",
        ] {
            room.remove(file);
        }
        room.put("limit", "100");
        let penalty = room.leave_the_penalty();
        assert_eq!(room.json()["refusal"], Value::Null);
        assert!(penalty.exists());
        room.run(APPLY).unwrap();
        assert!(!penalty.exists());
        assert_eq!(
            room.read("log"),
            "systemd-tmpfiles --create /etc/tmpfiles.d/keel-webmail.conf\nrestart dovecot.service\npostqueue -f\nenable keel-webmail.service\nstart keel-webmail.service\n"
        );
        assert!(!room.read(WEBMAIL_DROP_IN).contains("userip"));

        room.put("limit", "20");
        room.put("log", "");
        assert_eq!(
            room.json()["changes"],
            json!([
                "remove /etc/keel-webmail/ready",
                "write /etc/dovecot/conf.d/91-keel-panel-webmail.conf",
                "restart dovecot.service",
                "write /etc/keel-webmail/ready",
            ])
        );
        room.run(APPLY).unwrap();
        assert!(
            room.read(WEBMAIL_DROP_IN)
                .contains("userip_connections = 50\n")
        );
        assert!(room.path(WEBMAIL_READY).exists());
    }

    #[test]
    fn a_client_of_an_earlier_release_gets_its_entries_and_postfix_stays_as_root_has_set_it() {
        let room = Room::with_mail();
        room.run(APPLY).unwrap();
        let relay =
            "# the way out\nrelayhost = [relay.example.test]:587\nsmtp_sasl_auth_enable = yes\n";
        room.put(MAIN_CF, &(room.read(MAIN_CF) + relay));
        room.put(MASTER_CF, &(room.read(MASTER_CF) + "# of root\n"));
        let read = |files: [&str; 2]| files.map(|file| room.read(file));
        let of_postfix = read([MAIN_CF, MASTER_CF]);
        let now = read([WEBMAIL_CONFIG, WEBMAIL_DROP_IN]);
        let (config, _) = now[0].split_once("senders_map: ").unwrap();
        let (drop_in, _) = now[1].split_once("mail_attribute {").unwrap();
        let is_of_an_earlier_release = || {
            room.put(WEBMAIL_CONFIG, config);
            room.put(WEBMAIL_DROP_IN, drop_in);
            room.remove(WEBMAIL_KEEPS);
            room.put("log", "");
        };

        is_of_an_earlier_release();
        assert_eq!(
            room.json()["changes"],
            json!([
                "remove /etc/keel-webmail/ready",
                "write /etc/keel-webmail/config.yaml",
                "write /etc/dovecot/conf.d/91-keel-panel-webmail.conf",
                "restart dovecot.service",
                "restart keel-webmail.service",
                "write /etc/keel-webmail/ready",
                "write /etc/keel-webmail/keeps-entries",
            ])
        );
        room.run(APPLY).unwrap();
        assert_eq!(
            room.read("log"),
            "restart dovecot.service\npostqueue -f\nrestart keel-webmail.service\n"
        );
        assert_eq!(read([WEBMAIL_CONFIG, WEBMAIL_DROP_IN]), now);
        assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);

        is_of_an_earlier_release();
        room.put("late-entries", "");
        let refused = room.run(APPLY).unwrap_err();
        assert!(
            matches!(&refused, Fault::Refused { key: "webmail", detail } if detail.contains("the mail is set up")),
            "{refused:?}"
        );
        assert_eq!(room.read(WEBMAIL_DROP_IN), drop_in);
        assert!(!room.path(WEBMAIL_KEEPS).exists());
        assert!(room.path(&format!("{WEBMAIL}.active")).exists());
        assert_eq!(room.read("log"), "");
        room.remove("late-entries");
        room.run(APPLY).unwrap();
        assert_eq!(read([WEBMAIL_CONFIG, WEBMAIL_DROP_IN]), now);
        assert!(room.path(WEBMAIL_KEEPS).exists());
        assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);
        assert_eq!(read([MAIN_CF, MASTER_CF]), of_postfix);
    }

    #[test]
    fn a_filter_root_adds_later_gets_the_mail_and_the_signer_comes_back_after_it() {
        let room = Room::with_mail();
        room.run(APPLY).unwrap();
        let (main, signed) = (room.read(MAIN_CF), room.read(MASTER_CF));
        let skips = |master: &str| {
            let own = "  -o receive_override_options=no_header_body_checks\ncleanup unix n - y";
            master.replace("cleanup unix n - y", own)
        };
        let glued = |master: &str| skips(master).replace("  -o receive", "  -vo receive");
        let unsigned = STOCK_MASTER.to_owned() + SERVICES;
        for (file, own, ours, left) in [
            (
                MAIN_CF,
                main.clone() + "non_smtpd_milters = inet:a\n",
                &main,
                STOCK_MASTER.to_owned(),
            ),
            (
                MAIN_CF,
                main.clone() + "header_checks = pcre:/a\n",
                &main,
                STOCK_MASTER.to_owned(),
            ),
            (MASTER_CF, skips(&signed), &signed, skips(&unsigned)),
            (MASTER_CF, glued(&signed), &signed, glued(&unsigned)),
        ] {
            let is_filter = file == MAIN_CF;
            room.put(file, &own);
            room.put("log", "");
            let answer = room.json();
            if is_filter {
                let steps = [
                    "remove /etc/keel-mail-filter/ready",
                    "remove /etc/postfix/keel/submission-ready",
                    "write /etc/postfix/master.cf",
                    "reload postfix.service",
                    "disable keel-mail-filter.service",
                    "stop keel-mail-filter.service",
                    "remove /etc/keel-webmail/ready",
                    "write /etc/keel-webmail/config.yaml",
                    "remove /etc/keel-webmail/was-sending",
                    "disable keel-webmail-submit.socket",
                    "stop keel-webmail-submit.socket",
                    "remove /etc/systemd/system/keel-webmail-submit.socket",
                    "remove /etc/systemd/system/keel-webmail-submit.service",
                    "write /etc/postfix/keel/own-submission",
                    "write /etc/keel-mail-filter/own-filter",
                    "restart keel-webmail.service",
                    "write /etc/keel-webmail/ready",
                    "remove /etc/keel-webmail/sends",
                    "write /etc/keel-webmail/reads-only",
                ];
                assert_eq!(answer["notes"][0]["key"], "own_filter");
                assert_eq!(answer["refusal"], Value::Null);
                assert_eq!(answer["changes"], json!(steps));
                room.run(APPLY).unwrap();
            } else {
                room.put(OWN_FILTER, "");
                assert_eq!(answer["refusal"]["key"], "own_milter");
                let said = answer["refusal"]["detail"].as_str().unwrap();
                assert!(
                    said.contains("run by root, takes the signer of keel out"),
                    "{said}"
                );
                let refused = room.run(APPLY).unwrap_err().to_string();
                assert!(
                    refused.contains("has taken the signer of keel out"),
                    "{refused}"
                );
            }
            assert_eq!(room.read(MASTER_CF), left);
            let off = "disable keel-mail-filter.service\nstop keel-mail-filter.service\ndisable keel-webmail-submit.socket\nstop keel-webmail-submit.socket\nrestart keel-webmail.service\n";
            let off = if is_filter { off } else { "" };
            assert_eq!(room.read("log"), format!("reload postfix.service\n{off}"));
            assert!(!room.path(READY).exists());
            assert_eq!(room.path(OWN_FILTER).exists(), is_filter);
            assert_eq!(room.path(OWN_SENDS).exists(), is_filter);
            assert_eq!(room.path(SENDS).exists(), !is_filter);
            for (path, is_there) in [
                (WEBMAIL_SENDS, !is_filter),
                (WAY_OUT, !is_filter),
                (WAY_OUT_ON, !is_filter),
                (WEBMAIL_READS, is_filter),
            ] {
                assert_eq!(room.path(path).exists(), is_there, "{path}");
            }
            let sends = room.read(WEBMAIL_CONFIG).contains("smtp_socket: ");
            assert_eq!(sends, !is_filter);

            let before = room.files();
            let again = room.run(APPLY);
            assert_eq!(again.is_ok(), is_filter, "{again:?}");
            assert_eq!(room.files(), before);
            if !is_filter {
                room.put(OWN_FILTER, "");
                let refused = room.run(APPLY).unwrap_err().to_string();
                assert!(refused.contains("leaves postfix as it is"), "{refused}");
                assert_eq!(room.files(), before);
            }

            room.put(file, ours);
            room.run(APPLY).unwrap();
            assert_eq!(room.read(MASTER_CF), signed);
            assert!(room.path(READY).exists() && !room.path(OWN_FILTER).exists());
            for state in ["enabled", "active"] {
                assert!(room.path(&format!("{FILTER}.{state}")).exists(), "{state}");
            }
        }

        let taken = main.replace("virtual_transport = ", "virtual_transport = a:");
        room.put(MAIN_CF, &(taken + "header_checks = pcre:/a\n"));
        let refused = room.run(APPLY);
        assert!(
            matches!(
                refused,
                Err(Fault::Refused {
                    key: "postfix_taken",
                    ..
                })
            ),
            "{refused:?}"
        );
        assert_eq!(room.read(MASTER_CF), STOCK_MASTER);
        assert!(!room.path(READY).exists() && !room.path(OWN_FILTER).exists());
        assert!(!room.path(SENDS).exists());

        let smtps = "smtps inet n - y - - smtpd\n  -vo cleanup_service_name=keel-cleanup\n";
        for (own, master, named) in [
            ("cleanup_service_name = keel-cleanup\n", "", MAIN_CF),
            ("header_checks = pcre:/a\n", smtps, "smtps/inet"),
        ] {
            room.put(MAIN_CF, &(main.clone() + own));
            room.put(MASTER_CF, &(signed.clone() + master));
            let before = room.files();
            let refused = room.run(APPLY);
            assert!(
                matches!(&refused, Err(Fault::Refused { key: "own_master_cf", detail }) if detail.contains(named)),
                "{refused:?}"
            );
            assert_eq!(room.files(), before);
        }

        room.put(MASTER_CF, &signed);
        room.put(MAIN_CF, &(main + "header_checks = pcre:/a\n"));
        room.put("reload-fails", "");
        let failed = room.run(APPLY);
        assert!(matches!(failed, Err(Fault::Failed { .. })), "{failed:?}");
        assert_eq!(room.read(MASTER_CF), STOCK_MASTER);
        room.remove("reload-fails");
        room.put("postfix.service.active", "");
        room.put("log", "");
        room.run(APPLY).unwrap();
        assert_eq!(
            room.read("log"),
            "reload postfix.service\ndisable keel-webmail-submit.socket\nstop keel-webmail-submit.socket\nrestart keel-webmail.service\n"
        );
        assert!(room.path(OWN_FILTER).exists());
    }

    #[test]
    fn a_server_with_a_filter_of_its_own_gets_the_mail_and_nothing_of_the_signer() {
        let main = "myhostname = b\n";
        let cleaned = STOCK_MASTER.to_owned() + "  -o header_checks=regexp:/etc/a\n";
        let picked = STOCK_MASTER.replacen('\n', "\n  -o cleanup_service_name=pre\n", 1);
        for (own, master, named) in [
            (
                "non_smtpd_milters =\n  inet:localhost:11332\n",
                STOCK_MASTER,
                "non_smtpd_milters = inet:localhost:11332",
            ),
            (
                "cleanup_service_name = pre\n",
                STOCK_MASTER,
                "cleanup_service_name = pre",
            ),
            (
                "header_checks = regexp:/etc/a\n",
                STOCK_MASTER,
                "header_checks = regexp:/etc/a",
            ),
            ("", cleaned.as_str(), "its own header_checks"),
            (
                "receive_override_options = no_header_body_checks\n",
                picked.as_str(),
                "cleanup_service_name=pre",
            ),
        ] {
            let room = Room::with_mail();
            room.put(MAIN_CF, &(main.to_owned() + own));
            room.put(MASTER_CF, master);
            assert_eq!(room.json()["refusal"], Value::Null, "{named}");
            let said = room.run(TURN_ON).unwrap();
            let is_note = |line: &&String| line.starts_with("note: ") && line.contains(named);
            assert_eq!(said.iter().filter(is_note).count(), 1, "{said:?}");
            assert!(room.read(MAIN_CF).contains("virtual_transport = lmtp:"));
            assert_eq!(room.read(DROP_IN), [DROP_IN_TEXT, DOVECOT_PAIR].concat());
            assert_eq!(room.read(MASTER_CF), master);
            assert!(room.path(OWN_SENDS).exists() && !room.path(SENDS).exists());
            assert_eq!(room.read(KEEL_POLICY), KEEL_POLICY_TEXT);
            assert_eq!(
                fs::read_dir(room.path("/etc/keel-mail-filter"))
                    .unwrap()
                    .count(),
                1
            );
            let mode = fs::metadata(room.path(OWN_FILTER)).unwrap().mode();
            assert_eq!(mode & 0o7777, 0o644);
            assert!(!room.path(SEAL).exists() && !room.read(USERS).contains("keel-mail-filter"));
            assert!(!room.read("log").contains(FILTER));

            let before = room.files();
            assert_eq!(room.json()["changes"], json!([]), "{named}");
            assert_eq!(
                room.run(TURN_ON).unwrap().last().unwrap(),
                "nothing to change"
            );
            assert_eq!(room.files(), before);

            room.put(MAIN_CF, main);
            room.put(MASTER_CF, STOCK_MASTER);
            room.run(APPLY).unwrap();
            assert!(room.path(READY).exists() && !room.path(OWN_FILTER).exists());
            assert!(room.path(SENDS).exists() && !room.path(OWN_SENDS).exists());
            assert!(room.read(MASTER_CF).contains(SERVICES));
            assert!(room.path(&format!("{FILTER}.active")).exists());
        }
    }

    #[test]
    fn a_mark_of_a_filter_goes_with_the_filter_also_when_the_setup_is_refused() {
        let room = Room::with_mail();
        room.put("installed", FIRST);
        room.put(MAIN_CF, "myhostname = b\nnon_smtpd_milters = inet:a\n");
        let said = room.run(APPLY).unwrap();
        let mask = said.iter().find(|line| line.starts_with("==> mask"));
        assert!(
            mask.unwrap().ends_with("keel runs none of its own"),
            "{said:?}"
        );
        assert!(room.path(OWN_FILTER).exists());

        let main = room.read(MAIN_CF);
        room.put(MAIN_CF, &main.replace("non_smtpd_milters = inet:a\n", ""));
        room.put(KEEL_POLICY, "products: [");
        assert_eq!(room.json()["refusal"]["key"], "policy");
        let refused = room.run(APPLY);
        assert!(
            matches!(refused, Err(Fault::Refused { key: "policy", .. })),
            "{refused:?}"
        );
        assert!(!room.path(OWN_FILTER).exists() && !room.path(READY).exists());
    }

    #[test]
    fn a_setup_cut_short_before_the_signer_runs_is_finished_by_the_next_one() {
        let room = Room::with_mail();
        room.put("start-fails", "");
        let failed = room.run(APPLY);
        assert!(matches!(failed, Err(Fault::Failed { .. })), "{failed:?}");
        assert!(room.read(MASTER_CF).contains("keel-cleanup"));
        assert!(!room.path(READY).exists());

        room.remove("start-fails");
        room.remove(&format!("{FILTER}.enabled"));
        fs::remove_dir_all(room.path("run/keel-setup")).unwrap();
        room.run(APPLY).unwrap();
        for state in ["enabled", "active"] {
            assert!(room.path(&format!("{FILTER}.{state}")).exists(), "{state}");
            room.remove(&format!("{FILTER}.{state}"));
        }
        assert!(room.path(READY).exists());
        room.run(APPLY).unwrap();
        assert!(!room.path(&format!("{FILTER}.active")).exists());
    }

    #[test]
    fn a_server_of_an_earlier_release_gets_the_signer_and_the_agent_its_class() {
        let room = Room::with_mail();
        room.run(APPLY).unwrap();
        let signed = [MASTER_CF, KEEL_POLICY].map(|file| room.read(file));
        let older = KEEL_POLICY_TEXT.replacen(" mail_signing: {},", "", 1);
        assert_ne!(older, KEEL_POLICY_TEXT);
        room.put("installed", FIRST);
        room.put(MASTER_CF, STOCK_MASTER);
        room.put(KEEL_POLICY, &older);
        for part in ["etc", "var/lib"] {
            fs::remove_dir_all(room.path(part).join("keel-mail-filter")).unwrap();
        }
        for file in [SEAL, SENDS, "keel-mail-filter.service.active", "log"] {
            room.remove(file);
        }
        room.put(&format!("{AGENT}.active"), "");
        assert_eq!(room.json()["packages"], json!(["rspamd"]));
        room.run(APPLY).unwrap();
        assert_eq!([MASTER_CF, KEEL_POLICY].map(|file| room.read(file)), signed);
        assert_eq!(room.read("/etc/keel/agent.yaml.before-mail"), older);
        assert_eq!(
            room.read("log"),
            "apt-get update\nmask rspamd.service\napt-get install\nreload postfix.service\nstart keel-mail-filter.service\nrestart keel-privileged.service\n"
        );
        assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);
    }

    #[test]
    fn a_filter_of_the_server_is_left_alone_and_ours_stays_as_root_left_it() {
        let room = Room::with_mail();
        room.put("rspamd.service.enabled", "");
        room.put("rspamd.service.active", "");
        room.put("unread-units", "");
        room.run(APPLY).unwrap();
        assert!(!room.read("log").contains("rspamd.service"));
        assert_eq!(room.read("log").matches("daemon-reload").count(), 1);

        room.put(SEAL, "the key");
        fs::set_permissions(room.path(SEAL), Permissions::from_mode(0o644)).unwrap();
        room.put(FILTER_CONF, "changed");
        for state in ["enabled", "active"] {
            room.remove(&format!("{FILTER}.{state}"));
        }
        let said = room.run(APPLY).unwrap();
        let note = format!("{FILTER} does not run and is left so");
        assert!(said.iter().any(|line| line.contains(&note)), "{said:?}");
        assert_eq!(room.read(SEAL), "the key");
        let mode = fs::metadata(room.path(SEAL)).unwrap().mode();
        assert_eq!(mode & 0o7777, 0o600);
        assert_ne!(room.read(FILTER_CONF), "changed");
        room.run(TURN_ON).unwrap();
        assert!(room.path(&format!("{FILTER}.active")).exists());
        assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);
    }

    #[test]
    fn a_server_of_an_earlier_release_gets_the_services_of_mail_programs() {
        let room = Room::with_mail();
        room.run(APPLY).unwrap();
        let sends = [MASTER_CF, DROP_IN, MAIN_CF].map(|file| room.read(file));
        room.put(MASTER_CF, &sends[0].replace(SERVICES, ""));
        room.put(DROP_IN, "older");
        room.put(MAIN_CF, &sends[2].replace("message_size_limit", "#"));
        for file in [PEM, SENDERS, SENDS, "log"] {
            room.remove(file);
        }
        assert_eq!(
            room.json()["changes"],
            json!([
                "write /etc/postfix/keel/keel-panel-senders",
                "write /etc/ssl/keel/keel-panel-mail.pem",
                "write /etc/postfix/master.cf",
                "write /etc/dovecot/conf.d/90-keel-panel.conf",
                "write /etc/postfix/main.cf",
                "restart dovecot.service",
                "reload postfix.service",
                "write /etc/postfix/keel/submission-ready",
            ])
        );
        let before = [MASTER_CF, DROP_IN, MAIN_CF].map(|file| room.read(file));
        room.put("late-postfix", "");
        assert!(room.run(APPLY).is_err());
        let after = [MASTER_CF, DROP_IN, MAIN_CF].map(|file| room.read(file));
        assert_eq!(after, before);
        assert!(!room.path(SENDS).exists() && !room.path("log").exists());

        room.remove("late-postfix");
        let pair = room.read(PEM);
        room.run(APPLY).unwrap();
        assert_eq!(room.read(PEM), pair);
        assert_eq!(room.read(MASTER_CF), before[0].clone() + SERVICES);
        assert_eq!(room.read(DROP_IN), sends[1]);
        assert_eq!(
            room.read("log"),
            "restart dovecot.service\nreload postfix.service\npostqueue -f\n"
        );
        assert_eq!(room.run(APPLY).unwrap(), ["nothing to change"]);
    }

    #[test]
    fn a_submission_of_the_server_is_left_alone_and_the_rest_of_the_mail_works() {
        let own = STOCK_MASTER.to_owned() + "submission inet n - y - - smtpd\n  -o a=b\n";
        let sockets = "sl local_address rem_address st\n0: 00000000:01D1 00000000:0000 0A\n";
        for (master, listening) in [(own.as_str(), ""), (STOCK_MASTER, sockets)] {
            let room = Room::with_mail();
            room.put(MASTER_CF, master);
            room.put("/proc/net/tcp", listening);
            let answer = room.json();
            assert_eq!(answer["notes"][0]["key"], "own_submission", "{answer}");
            room.run(APPLY).unwrap();
            let wired = room.read(MASTER_CF);
            assert!(!wired.contains("keel-submit") && wired.contains("keel-cleanup"));
            assert_eq!(wired.contains("  -o a=b\n"), master == own);
            assert!(room.read(MAIN_CF).contains("virtual_transport = lmtp:"));
            assert!(room.path(OWN_SENDS).exists() && !room.path(SENDS).exists());
            let before = room.files();
            assert_eq!(room.json()["changes"], json!([]));
            assert_eq!(
                room.run(APPLY).unwrap().last().unwrap(),
                "nothing to change"
            );
            assert_eq!(room.files(), before);

            room.put(MASTER_CF, STOCK_MASTER);
            room.put("/proc/net/tcp", "");
            room.run(APPLY).unwrap();
            assert!(room.read(MASTER_CF).contains(SERVICES));
            assert!(!room.path(OWN_SENDS).exists() && room.path(SENDS).exists());

            room.put(
                MASTER_CF,
                &(room.read(MASTER_CF) + "587 inet n - y - - smtpd\n"),
            );
            room.run(APPLY).unwrap();
            let wired = room.read(MASTER_CF);
            assert!(!wired.contains("keel-submit") && wired.contains("587 inet"));
            assert!(room.path(OWN_SENDS).exists() && !room.path(SENDS).exists());
        }
    }

    #[test]
    fn a_port_of_a_service_root_took_out_may_be_taken_by_another_program() {
        let room = Room::with_mail();
        room.run(APPLY).unwrap();
        let sends = room.read(MASTER_CF);
        let all: Vec<&str> = SERVICES.split_inclusive("keel-submit\n").collect();
        let [first, second, third] = all[..] else {
            panic!("{all:?}");
        };
        room.put(MASTER_CF, &sends.replace(first, "#submissions inet\n"));
        for (port, is_taken) in [("024B", false), ("01D1", true)] {
            room.put(
                "/proc/net/tcp",
                &format!("sl local_address rem_address st\n0: 00000000:{port} 00000000:0000 0A\n"),
            );
            room.run(APPLY).unwrap();
            let wired = room.read(MASTER_CF);
            assert_eq!(wired.contains(first), !is_taken, "{wired}");
            assert_eq!(wired.contains(second), !is_taken, "{wired}");
            assert_eq!(wired.contains(third), !is_taken, "{wired}");
            assert_eq!(room.path(OWN_SENDS).exists(), is_taken);
            room.put(MASTER_CF, &wired.replace(first, ""));
        }
    }

    #[test]
    fn a_certificate_root_gives_dovecot_stays() {
        let room = Room::with_mail();
        room.put(
            DOVECOT_CONF,
            "!include_try conf.d/*.conf\n!include_try own-tls.conf\n",
        );
        room.run(APPLY).unwrap();
        let block = "ssl_server {\n  cert_file = /etc/ssl/own.pem\n}\n";
        for (file, text) in [
            (
                "/etc/dovecot/conf.d/10-ssl.conf",
                "ssl_server_cert_file = /etc/ssl/own.pem\n",
            ),
            ("/etc/dovecot/conf.d/11-own.conf", block),
            ("/etc/dovecot/own-tls.conf", block),
            ("/etc/dovecot/private/dovecot.pem", "the one of root"),
        ] {
            room.put(file, text);
            room.run(APPLY).unwrap();
            assert_eq!(room.read(DROP_IN), DROP_IN_TEXT, "{file}");
            room.remove(file);
            room.run(APPLY).unwrap();
            assert_eq!(room.read(DROP_IN), [DROP_IN_TEXT, DOVECOT_PAIR].concat());
        }
    }

    #[test]
    fn larger_letters_are_let_in_only_where_nothing_is_set_against_them() {
        for (text, is_larger) in [
            ("myhostname = a\n", true),
            (
                "message_size_limit = 10240000\nmailbox_size_limit = 0\n",
                true,
            ),
            ("message_size_limit = 20480000\n", false),
            ("mailbox_size_limit = 20000000\n", false),
            ("virtual_mailbox_limit = $mailbox_size_limit\n", false),
        ] {
            let after = String::from_utf8(pointed(&lines_of(text.as_bytes())).unwrap()).unwrap();
            let limits = after.matches("message_size_limit = 50000000\n").count();
            assert_eq!(limits, usize::from(is_larger), "{after}");
            assert!(!is_larger || !after.contains("10240000"), "{after}");
        }
    }

    #[test]
    fn the_settings_replace_free_values_and_leave_the_rest_of_the_file() {
        let text = concat!(
            "# virtual_transport = lmtp:a\n",
            "virtual_alias_maps = hash:/etc/a\n",
            "virtual_alias_maps =\n",
            "# kept\n",
            "  $virtual_maps\n",
            "virtual_mailbox_maps = hash:/etc/a,\n",
            "\n",
            "\thash:/etc/postfix/keel/keel-panel-mailboxes\n",
            "virtual_transport=virtual\n",
            "myhostname = caf\u{e9}"
        );
        let after = String::from_utf8(pointed(&lines_of(text.as_bytes())).unwrap()).unwrap();
        let wanted = concat!(
            "# virtual_transport = lmtp:a\n",
            "# kept\n",
            "virtual_mailbox_maps = hash:/etc/a,\n",
            "\n",
            "\thash:/etc/postfix/keel/keel-panel-mailboxes\n",
            "myhostname = caf\u{e9}\n",
            "virtual_mailbox_domains = hash:/etc/postfix/keel/keel-panel-domains\n",
            "virtual_alias_maps = hash:/etc/postfix/keel/keel-panel-aliases\n",
            "virtual_transport = lmtp:unix:private/dovecot-lmtp\n",
            "message_size_limit = 50000000\n",
        );
        assert_eq!(after, wanted);
        let again = pointed(&lines_of(wanted.as_bytes())).unwrap();
        assert_eq!(again, wanted.as_bytes());
    }
}
