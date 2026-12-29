mod master_cf;

use std::io;
use std::path::PathBuf;

use keel::agent::{POLICY, Policy};
use keel::policy_text::{Unfit, with_class};
use keel::sdk::serde_json::json;
use keel::setup::{Fault, Found, Refresh, Rights, Service, Setup};
use rand::TryRng;
use rand::rngs::SysRng;

use super::{
    Change, FOR_A_CHANGE, FOR_A_QUESTION, Line, MAIN_CF, Owner, PLAIN, POSTCONF, POSTFIX_UNIT,
    accepts, value_of,
};

pub(super) const RSPAMD: &str = "rspamd";
pub(super) const UNIT: Service = Service {
    unit: "keel-mail-filter.service",
    refresh: Refresh::Restart,
};
pub(super) const AGENT: Service = Service {
    unit: "keel-privileged.service",
    refresh: Refresh::Restart,
};
const STOCK_UNIT: &str = "rspamd.service";
const USER: &str = "keel-mail-filter";
const CONF: &str = "/etc/keel-mail-filter/rspamd.conf";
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
const LOCAL_MILTERS: &str = "non_smtpd_milters";
const MILTER: &str = "unix:/run/keel-mail-filter/milter.sock";

pub(super) struct Signer {
    files: Vec<Change>,
    policy: Option<(Found, String)>,
    is_wired: bool,
}

pub(super) fn keep_the_stock_one_off(setup: &mut Setup<'_>) -> Result<(), Fault> {
    setup.say(&format!(
        "==> mask {STOCK_UNIT}, so that the package {RSPAMD} does not start it; keel runs {}",
        UNIT.unit
    ));
    setup.done(SYSTEMCTL, &["mask", STOCK_UNIT], FOR_A_CHANGE)
}

impl Signer {
    pub(super) fn of(
        setup: &mut Setup<'_>,
        main: &[Line<'_>],
        has_postfix: bool,
    ) -> Result<Self, Fault> {
        has_no_other_milter(main)?;
        let service = master_cf::service_of(main);
        let master = setup.file(master_cf::FILE)?;
        let (wired, is_wired) = match master.content() {
            Some(before) => master_cf::wired(before, &service)?,
            None if has_postfix => {
                return Err(Fault::refused(
                    "own_master_cf",
                    format!(
                        "postfix is installed and {} is not there; put it back, for example with apt-get install --reinstall -o Dpkg::Options::=--force-confmiss postfix, and run the setup again",
                        master_cf::FILE
                    ),
                ));
            }
            None => (service.into_bytes(), false),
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
            is_wired,
        })
    }

    pub(super) fn prepare(&mut self, setup: &mut Setup<'_>) -> Result<Vec<Change>, Fault> {
        for (folder, rights) in FOLDERS {
            setup.own_folder(folder, rights)?;
        }
        setup.bring(&UNIT, !self.is_wired)?;
        Ok(std::mem::take(&mut self.files))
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
        setup.service(&UNIT)
    }
}

pub(super) fn accepted(setup: &Setup<'_>) -> Result<(), Fault> {
    accepts(setup, RUNUSER, &CONFIGTEST, "mail_filter_check")?;
    let args = [
        "-P",
        "pickup/*/cleanup_service_name",
        "keel-cleanup/unix/non_smtpd_milters",
    ];
    let read = setup.ask(POSTCONF, &args, FOR_A_QUESTION)?.whole()?.out;
    let says = |service: &str, value: &str| {
        read.lines()
            .any(|line| line.starts_with(service) && line.contains(value))
    };
    match says("pickup/", "= keel-cleanup") && says("keel-cleanup/", MILTER) {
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

fn has_no_other_milter(main: &[Line<'_>]) -> Result<(), Fault> {
    let milters = value_of(main, LOCAL_MILTERS);
    let cleanup = value_of(main, master_cf::CLEANUP_NAME);
    let set = match (milters.as_str(), cleanup.as_str()) {
        ("" | MILTER, "" | master_cf::CLEANUP) => return Ok(()),
        ("" | MILTER, _) => format!("{} = {cleanup}", master_cf::CLEANUP_NAME),
        _ => format!("{LOCAL_MILTERS} = {milters}"),
    };
    Err(own_milter(&format!("{MAIN_CF} sets {set}")))
}

fn own_milter(found: &str) -> Fault {
    Fault::refused(
        "own_milter",
        format!(
            "{found}, so the mail of the programs of this server goes through a filter of its own already. The setup changes nothing, and that mail goes on as before, without the signature of keel. If nothing needs that filter, remove the setting and run the setup again"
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
