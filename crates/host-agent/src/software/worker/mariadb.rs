use std::fs;
use std::io;
use std::path::Path;

use super::{Run, unit_file};
use crate::accounts::Accounts;
use crate::ops::mariadb::server;
use crate::policy::{Policy, tool};
use crate::postgres::files::{Folder, PUBLIC, is_directory, look};
use crate::process;
use crate::protocol::{
    ERROR_FOREIGN, ERROR_HELD, ERROR_INTERRUPTED, ERROR_PORT, ERROR_STOPPED, Failure,
};
use crate::software::apt::Action;
use crate::software::catalogue::{Held, Inventory};
use crate::software::store::Store;
use crate::software::{FAILED, INACTIVE, inventory, standing};

const PACKAGE: &str = "mariadb-server";
const SERVICE: &str = "mariadb";
const SERVICE_NAMES: [&str; 3] = [SERVICE, "mysql", "mysqld"];
const SERVICE_SUFFIX: &str = ".service";
const OWNER: &str = "mysql";
const INSTALLING: &str = "mariadb.installing";
const REMOVING: &str = "mariadb.removing";
const AWAKE: [&str; 2] = ["active", "reloading"];
const DOWN: [&str; 2] = [INACTIVE, FAILED];
const PORT: u16 = 3306;
const LISTENS: &str = "0A";
const LISTENERS: &str = "proc/net/tcp";
const LISTENERS_V6: &str = "proc/net/tcp6";
const DATA: &str = "var/lib/mysql";
const ETC: &str = "etc";
const SETTINGS: [&str; 2] = ["mysql", "mariadb.conf.d"];
const OWN_SETTINGS: &str = "70-keel-panel.cnf";
const LOCAL_ONLY: &str = "[mysqld]\nbind-address = 127.0.0.1\n";

pub(in crate::software) fn unfinished(store: &Store) -> Result<bool, Failure> {
    Ok(store.flagged(INSTALLING)? || store.flagged(REMOVING)?)
}

pub(crate) fn startable(policy: &Policy, service: &str) -> Result<(), Failure> {
    let name = service.strip_suffix(SERVICE_SUFFIX).unwrap_or(service);
    if !SERVICE_NAMES.contains(&name) {
        return Ok(());
    }
    let unchecked = match Store::open(&policy.tools().software_dir)? {
        Some(store) => store.flagged(INSTALLING)?,
        None => false,
    };
    if unchecked {
        return Err(Failure::new(
            ERROR_INTERRUPTED,
            "the installation of MariaDB is not finished, so nobody knows yet whether the server is closed to the network; repeat the installation or remove the program",
        ));
    }
    Ok(())
}

fn forget(store: &Store) -> Result<(), Failure> {
    store.unflag(INSTALLING)?;
    store.unflag(REMOVING)
}

impl Run<'_> {
    pub(super) fn check_mariadb(&mut self, before: &Inventory) -> Result<(), Failure> {
        if !self.policy.allows_service(SERVICE) {
            return Err(Failure::policy(format!(
                "the policy does not allow the service {SERVICE}: services lacks it"
            )));
        }
        server::reachable(self.policy)?;
        match self.job.action {
            Action::Install => self.check_place(before),
            Action::Remove => self.check_empty(),
        }
    }

    fn check_place(&mut self, before: &Inventory) -> Result<(), Failure> {
        let package = before.state(PACKAGE);
        if package == Some(Held::Whole) && !self.store.flagged(INSTALLING)? {
            return self.store.unflag(REMOVING);
        }
        if package.is_some() && !unfinished(&self.store)? {
            return Ok(());
        }
        if let Some(other) = before.other_mysql() {
            return Err(foreign(&format!(
                "another MySQL server is on this host, the package {other}"
            )));
        }
        self.check_data()?;
        let awake = package.is_some() && self.awake()?;
        if !awake && taken(&self.policy.tools().system_root)? {
            return Err(Failure::new(
                ERROR_PORT,
                format!("another program listens on {PORT}"),
            ));
        }
        self.mariadb_at_risk = package.is_some() && !awake;
        Ok(())
    }

    fn check_data(&self) -> Result<(), Failure> {
        let path = self.policy.tools().system_root.join(DATA);
        let Some(stat) = look(&path)? else {
            return Ok(());
        };
        if !is_directory(&stat) {
            return Err(foreign(&format!(
                "{} is a link or not a directory",
                path.display()
            )));
        }
        let owner = Accounts::new(self.policy).user(OWNER)?;
        if owner.is_none_or(|owner| owner.uid != stat.st_uid) {
            return Err(foreign(&format!(
                "{} does not belong to the user {OWNER}",
                path.display()
            )));
        }
        Ok(())
    }

    fn check_empty(&mut self) -> Result<(), Failure> {
        let package = inventory(self.policy)?.state(PACKAGE);
        if package.is_none() {
            return Ok(());
        }
        let state = standing(self.policy, &unit_file(SERVICE))?.state;
        if !AWAKE.contains(&state.as_str()) {
            let down = DOWN.contains(&state.as_str());
            if down && self.store.flagged(INSTALLING)? {
                if !self.mariadb_at_risk {
                    self.log.say(
                        "the installation of this server was never finished and it does not run, so it is removed without being asked",
                    );
                }
                self.mariadb_at_risk = true;
                return Ok(());
            }
            if down && package == Some(Held::Broken) && self.store.flagged(REMOVING)? {
                return Ok(());
            }
            return Err(Failure::new(
                ERROR_STOPPED,
                format!("the service {SERVICE} does not run, so it cannot say whether it is empty"),
            ));
        }
        let held = server::holdings(self.policy)?;
        if held.is_empty() {
            return Ok(());
        }
        Err(Failure::new(
            ERROR_HELD,
            format!("MariaDB still holds {}", held.join(", ")),
        ))
    }

    fn awake(&self) -> Result<bool, Failure> {
        let now = standing(self.policy, &unit_file(SERVICE))?;
        Ok(AWAKE.contains(&now.state.as_str()))
    }

    pub(super) fn open_mariadb(&mut self, found: &Inventory) -> Result<(), Failure> {
        if self.job.action == Action::Remove || found.state(PACKAGE).is_some() {
            return Ok(());
        }
        self.store.flag(INSTALLING)?;
        self.mariadb_at_risk = true;
        keep_local(&self.policy.tools().system_root.join(ETC))
    }

    pub(super) fn begin_mariadb(&mut self) -> Result<(), Failure> {
        if self.job.action == Action::Install {
            return Ok(());
        }
        self.check_empty()?;
        self.mariadb_at_risk = true;
        self.store.flag(REMOVING)
    }

    pub(super) fn finish_mariadb(&mut self) -> Result<(), Failure> {
        if self.job.action == Action::Remove {
            self.log
                .say("the data in /var/lib/mysql and the settings in /etc/mysql stay on the disk");
            return forget(&self.store);
        }
        if !unfinished(&self.store)? {
            self.log.say(
                "MariaDB was on this server before, so its settings and its service are left as they are",
            );
            return Ok(());
        }
        self.mariadb_at_risk = true;
        self.forget_starts(SERVICE)?;
        self.turn_mariadb("enable")?;
        let exposed = server::exposure(self.policy).map_err(|failure| {
            foreign(&format!(
                "root cannot ask the server over its socket: {}",
                failure.detail
            ))
        })?;
        if !exposed.is_empty() {
            return Err(foreign(&format!(
                "{}, and the agent changes neither settings nor accounts it did not make",
                exposed.join(", ")
            )));
        }
        forget(&self.store)?;
        self.mariadb_at_risk = false;
        Ok(())
    }

    pub(super) fn abandon_mariadb(&mut self) -> Result<(), Failure> {
        let removal = self.job.action == Action::Remove;
        if !removal || self.store.flagged(INSTALLING)? {
            self.shut_mariadb()?;
        }
        match inventory(self.policy)?.state(PACKAGE) {
            None => forget(&self.store),
            Some(Held::Whole) if removal => self.store.unflag(REMOVING),
            Some(_) => Ok(()),
        }
    }

    fn shut_mariadb(&mut self) -> Result<(), Failure> {
        let down = standing(self.policy, &unit_file(SERVICE))
            .is_ok_and(|now| DOWN.contains(&now.state.as_str()) && now.starts != Some(true));
        if down {
            return Ok(());
        }
        self.turn_mariadb("disable")
    }

    fn turn_mariadb(&mut self, verb: &str) -> Result<(), Failure> {
        let systemctl = &self.policy.tools().systemctl;
        self.log.say(&format!("{verb} {SERVICE}"));
        let output = self.attempt(
            systemctl,
            &[verb, "--now", &unit_file(SERVICE)],
            self.policy.timeout(tool::SYSTEMCTL),
        )?;
        process::checked(systemctl, output).map(drop)
    }
}

fn keep_local(etc: &Path) -> Result<(), Failure> {
    let mut folder = Folder::make(etc)?;
    for name in SETTINGS {
        folder = folder.make_inner(name)?;
    }
    if folder.stat(OWN_SETTINGS)?.is_some() {
        return Ok(());
    }
    folder.put(OWN_SETTINGS, LOCAL_ONLY, PUBLIC)
}

fn taken(root: &Path) -> Result<bool, Failure> {
    for table in [LISTENERS, LISTENERS_V6] {
        let path = root.join(table);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if table == LISTENERS_V6 && error.kind() == io::ErrorKind::NotFound => {
                continue;
            }
            Err(error) => return Err(Failure::io(path.display(), &error)),
        };
        if text.lines().any(listens) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn listens(line: &str) -> bool {
    let mut fields = line.split_whitespace().skip(1);
    let local = fields.next().unwrap_or_default();
    fields.nth(1) == Some(LISTENS) && local.ends_with(&format!(":{PORT:04X}"))
}

fn foreign(reason: &str) -> Failure {
    Failure::new(ERROR_FOREIGN, format!("MariaDB: {reason}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_is_taken_by_whoever_listens_on_it_and_not_by_a_connection_to_it() {
        let listener = "   1: 00000000:0CEA 00000000:0000 0A 00000000:00000000 00:00000000 00000000   110        0 21034 1";
        let v6 = "   0: 00000000000000000000000000000000:0CEA 00000000000000000000000000000000:0000 0A 00000000:00000000";
        assert!(listens(listener) && listens(v6));
        for free in [
            "  sl  local_address rem_address   st tx_queue rx_queue",
            "   2: 0100007F:0CEB 00000000:0000 0A 00000000:00000000",
            "   3: 0100007F:0CEA 0100007F:A1B2 06 00000000:00000000",
            "   4: 0100007F:A1B2 0100007F:0CEA 01 00000000:00000000",
            "",
        ] {
            assert!(!listens(free), "{free}");
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(taken(dir.path()).is_err());
        fs::create_dir_all(dir.path().join("proc/net")).unwrap();
        fs::write(dir.path().join(LISTENERS), "  sl  local_address\n").unwrap();
        assert!(!taken(dir.path()).unwrap());
        fs::write(dir.path().join(LISTENERS_V6), v6).unwrap();
        assert!(taken(dir.path()).unwrap());
    }
}
