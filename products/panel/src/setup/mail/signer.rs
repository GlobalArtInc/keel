mod master_cf;

use std::io;
use std::path::PathBuf;

use keel::agent::{POLICY, Policy};
use keel::policy_text::{Unfit, with_class};
use keel::sdk::serde_json::json;
use keel::setup::{Fault, Found, Refresh, Rights, Service, Setup};
use rand::TryRng;
use rand::rngs::SysRng;

use self::master_cf::Entry;
use super::{
    Change, FOR_A_CHANGE, FOR_A_QUESTION, MAIN_CF, Owner, PLAIN, POSTCONF, POSTFIX_UNIT, accepts,
    lines_of,
};

pub(super) const RSPAMD: &str = "rspamd";
pub(super) const UNIT: Service = Service {
    unit: "keel-mail-filter.service",
    refresh: Refresh::Restart,
};
const AGENT: Service = Service {
    unit: "keel-privileged.service",
    refresh: Refresh::Restart,
};
const STOCK_UNIT: &str = "rspamd.service";
const USER: &str = "keel-mail-filter";
const CONF: &str = "/etc/keel-mail-filter/rspamd.conf";
const READY: &str = "/etc/keel-mail-filter/ready";
const STATE: &str = "/var/lib/keel-mail-filter";
const SEAL: &str = "/etc/keel/mail-keys.key";
const SEAL_LENGTH: usize = 32;
const KEPT_POLICY: &str = "/etc/keel/agent.yaml.before-mail";
const PRODUCT: &str = "panel";
const CLASS: &str = "mail_signing";
pub(super) const OWNER: Owner = Owner {
    name: USER,
    home: STATE,
    taken: "mail_filter_taken",
    work: "sign the mail",
};
const ETC: (&str, Rights) = (
    "/etc/keel",
    Rights {
        user: "root",
        group: "root",
        mode: 0o755,
    },
);
const FOLDERS: [(&str, Rights); 3] = [
    (
        "/etc/keel-mail-filter",
        Rights {
            user: "root",
            group: "root",
            mode: 0o755,
        },
    ),
    (
        "/var/lib/keel-panel-dkim",
        Rights {
            user: "root",
            group: USER,
            mode: 0o750,
        },
    ),
    (
        STATE,
        Rights {
            user: USER,
            group: USER,
            mode: 0o700,
        },
    ),
];
const FOR_ROOT_ALONE: Rights = Rights {
    user: "root",
    group: "root",
    mode: 0o600,
};
const FILES: [(&str, &str, &Service); 4] = [
    (CONF, include_str!("signer/rspamd.conf"), &UNIT),
    (
        "/etc/keel-mail-filter/sign.lua",
        include_str!("signer/sign.lua"),
        &UNIT,
    ),
    (
        "/etc/keel-mail-filter/origin",
        include_str!("signer/origin"),
        &POSTFIX_UNIT,
    ),
    (
        "/etc/systemd/system/keel-mail-filter.service",
        include_str!("../../../../../deploy/systemd/keel-mail-filter.service"),
        &UNIT,
    ),
];

const SYSTEMCTL: &str = "systemctl";
const RUNUSER: &str = "runuser";
const CONFIGTEST: [&str; 8] = ["-u", USER, "--", "rspamadm", "configtest", "-s", "-c", CONF];
const LEFT_ALONE: &str = "The setup changes nothing, and that mail goes on as before";

pub(super) struct Signer {
    files: Vec<Change>,
    policy: Option<(Found, String)>,
    ready: Found,
    is_wired: bool,
    is_unmarked: bool,
}

pub(super) fn keep_the_stock_one_off(setup: &mut Setup<'_>) -> Result<(), Fault> {
    setup.say(&format!(
        "==> mask {STOCK_UNIT}, so that the package {RSPAMD} does not start it; keel runs {}",
        UNIT.unit
    ));
    setup.done(SYSTEMCTL, &["mask", STOCK_UNIT], FOR_A_CHANGE)
}

pub(super) fn give_way(setup: &mut Setup<'_>) -> Result<(), Fault> {
    let Some(other) = other_filter(setup)? else {
        return Ok(());
    };
    let (main, master) = (setup.file(MAIN_CF)?, setup.file(master_cf::FILE)?);
    let before = master.content().unwrap_or_default();
    let after = master_cf::unwired(before, main.content().unwrap_or_default())?;
    if after == before && !setup.is_stale(&POSTFIX_UNIT)? {
        return Ok(());
    }
    setup.give_way();
    let ready = setup.file(READY)?;
    setup.remove(&ready)?;
    setup.write(&master, &after, PLAIN, Some(&POSTFIX_UNIT))?;
    setup.refresh(&POSTFIX_UNIT)?;
    let done = match setup.is_check() {
        true => format!(
            "keel panel setup mail, run by root, takes the signer of keel out of {}, and then that mail goes on as root has set it",
            master_cf::FILE
        ),
        false => format!(
            "The setup has taken the signer of keel out of {}, so that mail goes on as root has set it",
            master_cf::FILE
        ),
    };
    Err(own_milter(&other, &done))
}

fn other_filter(setup: &Setup<'_>) -> Result<Option<String>, Fault> {
    let (main, master) = (setup.file(MAIN_CF)?, setup.file(master_cf::FILE)?);
    let written = master_cf::other_filter(
        &lines_of(main.content().unwrap_or_default()),
        &master_cf::entries_of(master.content().unwrap_or_default()),
    );
    let is_there = main.content().is_some() && master.content().is_some() && setup.has(POSTCONF);
    if written.is_some() || !is_there {
        return Ok(written);
    }
    accepts(setup, POSTCONF, &["-n"], "postfix_check")?;
    let (main, services) = read_by_postfix(setup)?;
    Ok(master_cf::other_filter(
        &lines_of(main.as_bytes()),
        &services,
    ))
}

fn read_by_postfix(setup: &Setup<'_>) -> Result<(String, Vec<Entry>), Fault> {
    let args = [&["-x"][..], &master_cf::FILTERS[..]].concat();
    let main = setup.ask(POSTCONF, &args, FOR_A_QUESTION)?.whole()?.out;
    let args = [
        "-xP",
        master_cf::PICKUP,
        master_cf::CLEANUP,
        master_cf::OURS,
    ];
    let services = setup.ask(POSTCONF, &args, FOR_A_QUESTION)?.whole()?.out;
    Ok((main, master_cf::entries_read(&services)))
}

impl Signer {
    pub(super) fn of(setup: &mut Setup<'_>, has_postfix: bool) -> Result<Self, Fault> {
        if let Some(other) = other_filter(setup)? {
            return Err(own_milter(&other, LEFT_ALONE));
        }
        let master = setup.file(master_cf::FILE)?;
        let (wired, is_wired) = match master.content() {
            Some(before) => master_cf::wired(before)?,
            None if has_postfix => {
                return Err(Fault::refused(
                    "own_master_cf",
                    format!(
                        "postfix is installed and {} is not there; put it back, for example with apt-get install --reinstall -o Dpkg::Options::=--force-confmiss postfix, and run the setup again",
                        master_cf::FILE
                    ),
                ));
            }
            None => (master_cf::SERVICE.as_bytes().to_vec(), false),
        };
        let mut files = Vec::new();
        for (file, text, service) in FILES {
            files.push(Change {
                file,
                found: setup.file(file)?,
                after: text.as_bytes().to_vec(),
                service,
            });
        }
        files.push(Change {
            file: master_cf::FILE,
            found: master,
            after: wired,
            service: &POSTFIX_UNIT,
        });
        Ok(Self {
            files,
            policy: allowed(setup)?,
            ready: setup.file(READY)?,
            is_wired,
            is_unmarked: false,
        })
    }

    pub(super) fn prepare(&mut self, setup: &mut Setup<'_>) -> Result<Vec<Change>, Fault> {
        let changes = |change: &Change| change.found.content() != Some(change.after.as_slice());
        if self.policy.is_some() || self.files.iter().any(changes) {
            setup.remove(&self.ready)?;
            self.is_unmarked = self.ready.content().is_some();
        }
        for (folder, rights) in FOLDERS {
            setup.own_folder(folder, rights)?;
        }
        setup.bring(&UNIT, !self.is_wired || self.ready.content().is_none())?;
        Ok(std::mem::take(&mut self.files))
    }

    pub(super) fn put_back(&self, setup: &mut Setup<'_>) -> Result<(), Fault> {
        match self.ready.content() {
            Some(_) => say_ready(setup),
            None => Ok(()),
        }
    }

    pub(super) fn turn_on(self, setup: &mut Setup<'_>) -> Result<(), Fault> {
        setup.folder(ETC.0, ETC.1)?;
        seal(setup)?;
        if let Some((found, after)) = &self.policy {
            if !setup.is_check() {
                setup.say(&format!(
                    "==> keep {POLICY} as it was in {KEPT_POLICY} and add the class {CLASS} to it"
                ));
                setup.keep(found, KEPT_POLICY)?;
            }
            setup.write(found, after.as_bytes(), PLAIN, Some(&AGENT))?;
        }
        setup.read_units(UNIT.unit)?;
        setup.service(&UNIT)?;
        setup.refresh(&AGENT)?;
        if setup.is_check() && self.is_unmarked {
            setup.plan(&format!("write {READY}"));
            return Ok(());
        }
        say_ready(setup)
    }
}

fn say_ready(setup: &mut Setup<'_>) -> Result<(), Fault> {
    let found = setup.file(READY)?;
    setup.write(&found, b"", PLAIN, None).map(drop)
}

pub(super) fn accepted(setup: &Setup<'_>) -> Result<(), Fault> {
    accepts(setup, RUNUSER, &CONFIGTEST, "mail_filter_check")?;
    let (main, services) = read_by_postfix(setup)?;
    if let Some(other) = master_cf::other_filter(&lines_of(main.as_bytes()), &services) {
        return Err(own_milter(&other, LEFT_ALONE));
    }
    let value = |service: &str, name: &str| {
        let entry = services.iter().find(|entry| entry.name == service)?;
        entry.option(name)
    };
    let is_ours = value(master_cf::PICKUP, master_cf::CLEANUP_NAME) == Some(master_cf::OURS)
        && value(master_cf::OURS, master_cf::HEADER_CHECKS) == Some(master_cf::ORIGIN)
        && value(master_cf::OURS, master_cf::LOCAL_MILTERS)
            .is_some_and(|milters| milters.contains(master_cf::MILTER));
    match is_ours {
        true => Ok(()),
        false => Err(Fault::refused(
            "postfix_check",
            format!(
                "postfix does not read the services of keel from {}",
                master_cf::FILE
            ),
        )),
    }
}

fn own_milter(other: &str, done: &str) -> Fault {
    Fault::refused(
        "own_milter",
        format!(
            "{other}. {done}, without the signature of keel. If nothing needs that setting, remove it and run the setup again"
        ),
    )
}

fn allowed(setup: &mut Setup<'_>) -> Result<Option<(Found, String)>, Fault> {
    let found = setup.file(POLICY)?;
    let Some(before) = found.content() else {
        setup.say(&format!(
            "{POLICY} is not there, so the class {CLASS} is not added; keel cannot make the keys of the mail without it"
        ));
        return Ok(None);
    };
    let unread = |why: String| {
        Fault::refused(
            "policy",
            format!("{POLICY} is not read; put it right and run the setup again: {why}"),
        )
    };
    let before = std::str::from_utf8(before).map_err(|error| unread(error.to_string()))?;
    if read(setup, before)?
        .map_err(unread)?
        .class(PRODUCT, CLASS)
        .is_some()
    {
        return Ok(None);
    }
    let by_hand = || {
        Fault::refused(
            "policy_layout",
            format!(
                "{POLICY} is not laid out the way this command can add to; put {CLASS}: {{}} into the classes of the product {PRODUCT} by hand and run the setup again"
            ),
        )
    };
    let after = with_class(before, PRODUCT, CLASS, "{}").map_err(|unfit| match unfit {
        Unfit::Unread(why) => unread(why.to_string()),
        Unfit::Taken(_) | Unfit::Layout => by_hand(),
    })?;
    match read(setup, &after)? {
        Ok(policy) if policy.class(PRODUCT, CLASS) == Some(&json!({})) => Ok(Some((found, after))),
        _ => Err(by_hand()),
    }
}

fn read(setup: &Setup<'_>, text: &str) -> Result<Result<Policy, String>, Fault> {
    let trial = setup.trial(text)?;
    Ok(Policy::load(trial.path()).map_err(|error| error.to_string()))
}

fn seal(setup: &mut Setup<'_>) -> Result<(), Fault> {
    let found = setup.file(SEAL)?;
    if found.content().is_some() {
        return setup.own_file(SEAL, FOR_ROOT_ALONE);
    }
    let mut key = [0u8; SEAL_LENGTH];
    SysRng.try_fill_bytes(&mut key).map_err(|error| Fault::Io {
        path: PathBuf::from(SEAL),
        source: io::Error::other(error.to_string()),
    })?;
    let digits: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
    setup
        .write(
            &found,
            format!("{digits}\n").as_bytes(),
            FOR_ROOT_ALONE,
            None,
        )
        .map(drop)
}
