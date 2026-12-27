use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

use super::{Run, unit_file};
use crate::accounts::Accounts;
use crate::ops::mariadb::server;
use crate::policy::{Policy, tool};
use crate::postgres::files::{Folder, PUBLIC, is_directory, look};
use crate::process;
use crate::protocol::{
    ERROR_EXEC_FAILED, ERROR_FOREIGN, ERROR_HELD, ERROR_INTERRUPTED, ERROR_PORT, ERROR_STOPPED,
    Failure,
};
use crate::software::apt::{Action, Plan};
use crate::software::catalogue::{Held, Inventory, MARIADB_SERVER as PACKAGE};
use crate::software::store::Store;
use crate::software::{FAILED, INACTIVE, inventory, standing};

const SERVICE: &str = "mariadb";
const SOCKET: &str = "mariadb.socket";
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
const FLAG_HEAD: &str = "debian-";
const FLAG_TAIL: &str = ".flag";
const MYSQL_8_FILE: &str = "undo_001";
const MYSQL_8: [u64; 2] = [8, 0];
const LAST_MYSQL: [u64; 2] = [5, 7];
const FIRST_MARIADB: [u64; 2] = [10, 0];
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
        match self.job.action {
            Action::Install => self.check_place(before),
            Action::Remove => self.check_empty(),
        }
    }

    fn check_place(&mut self, before: &Inventory) -> Result<(), Failure> {
        let package = before.state(PACKAGE);
        if package.is_some() && !self.store.flagged(INSTALLING)? {
            return match package {
                Some(Held::Whole) => self.store.unflag(REMOVING),
                _ => Ok(()),
            };
        }
        if let Some(other) = before.other_mysql() {
            return Err(foreign(&format!(
                "another MySQL server is on this host, the package {other}"
            )));
        }
        self.check_data()?;
        let awake = package.is_some() && self.awake()?;
        if !awake && !listeners(&self.policy.tools().system_root)?.is_empty() {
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

    pub(super) fn keep_mariadb_data(&self, plan: &Plan) -> Result<(), Failure> {
        match plan.unpacked.iter().find(|package| package.name == PACKAGE) {
            Some(package) => fits(&self.policy.tools().system_root.join(DATA), &package.to),
            None => Ok(()),
        }
    }

    fn check_empty(&mut self) -> Result<(), Failure> {
        let now = inventory(self.policy)?;
        if now.state(PACKAGE).is_none() {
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
            if down && now.leaving(PACKAGE) && self.store.flagged(REMOVING)? {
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
        if !self.store.flagged(INSTALLING)? {
            self.log.say(
                "MariaDB was on this server before, so its settings and its accounts are left as they are",
            );
            return self.bring_mariadb_back();
        }
        self.mariadb_at_risk = true;
        self.forget_starts(SERVICE)?;
        self.turn_mariadb("enable")?;
        let mut exposed = server::exposure(self.policy).map_err(|failure| {
            foreign(&format!(
                "root cannot ask the server over its socket: {}",
                failure.detail
            ))
        })?;
        exposed.extend(self.reached()?);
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

    fn bring_mariadb_back(&mut self) -> Result<(), Failure> {
        if !self.store.flagged(REMOVING)? {
            return Ok(());
        }
        let now = standing(self.policy, &unit_file(SERVICE))?;
        if now.starts == Some(true) && !AWAKE.contains(&now.state.as_str()) {
            self.forget_starts(SERVICE)?;
            self.control("start", SERVICE)?;
        }
        self.store.unflag(REMOVING)
    }

    fn reached(&self) -> Result<Vec<String>, Failure> {
        let mut found = Vec::new();
        let local = |address: &Option<IpAddr>| {
            address.is_some_and(|address| address.to_canonical().is_loopback())
        };
        if !listeners(&self.policy.tools().system_root)?
            .iter()
            .all(local)
        {
            found.push(format!(
                "something listens on port {PORT} at an address outside the loopback"
            ));
        }
        let socket = standing(self.policy, SOCKET)?;
        if socket.starts == Some(true) || !DOWN.contains(&socket.state.as_str()) {
            found.push(format!(
                "{SOCKET} is turned on, and systemd opens port {PORT} for it on every address"
            ));
        }
        Ok(found)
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

fn fits(data: &Path, candidate: &str) -> Result<(), Failure> {
    let failed = |error: &io::Error| Failure::io(data.display(), error);
    let entries = match fs::read_dir(data) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(failed(&error)),
    };
    let mut newest: Option<Vec<u64>> = None;
    for entry in entries {
        let name = entry.map_err(|error| failed(&error))?.file_name();
        let name = name.to_string_lossy();
        let Some(stated) = name
            .strip_prefix(FLAG_HEAD)
            .and_then(|rest| rest.strip_suffix(FLAG_TAIL))
        else {
            continue;
        };
        let version = numbers(stated).ok_or_else(|| {
            foreign(&format!(
                "{} holds the flag {name:?}, which names no version, so nobody knows what the package would do with the data",
                data.display()
            ))
        })?;
        newest = newest.max(Some(version));
    }
    let of_mysql_8 = match fs::metadata(data.join(MYSQL_8_FILE)) {
        Ok(found) => found.is_file(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(failed(&error)),
    };
    let found = match newest {
        None if !of_mysql_8 => return Ok(()),
        None => {
            return Err(moved(
                data,
                &format!("holds {MYSQL_8_FILE}, a file of MySQL 8.0"),
            ));
        }
        Some(version) if version == LAST_MYSQL && of_mysql_8 => MYSQL_8.to_vec(),
        Some(version) => version,
    };
    let own = release(candidate).ok_or_else(|| {
        Failure::new(
            ERROR_EXEC_FAILED,
            format!(
                "apt-get offers {PACKAGE} {candidate:?}, a version the agent does not read, so it cannot tell whether the data in {} fits",
                data.display()
            ),
        )
    })?;
    let between =
        found.as_slice() > LAST_MYSQL.as_slice() && found.as_slice() < FIRST_MARIADB.as_slice();
    if found <= own && !between {
        return Ok(());
    }
    Err(moved(
        data,
        &format!(
            "is of version {}, and apt-get offers {}",
            dotted(&found),
            dotted(&own)
        ),
    ))
}

fn moved(data: &Path, found: &str) -> Failure {
    foreign(&format!(
        "{data} {found}; the package cannot take this data over, it would rename the directory and start an empty server; move {data} away or bring the data to a version that fits",
        data = data.display()
    ))
}

fn numbers(version: &str) -> Option<Vec<u64>> {
    version.split('.').map(|part| part.parse().ok()).collect()
}

fn release(version: &str) -> Option<Vec<u64>> {
    let version = version.split_once(':').map_or(version, |(_, rest)| rest);
    let mut parts = version.split('.');
    let first = parts.next()?.parse().ok()?;
    let second = parts.next()?.parse().ok()?;
    parts.next()?;
    Some(vec![first, second])
}

fn dotted(version: &[u64]) -> String {
    let parts: Vec<String> = version.iter().map(u64::to_string).collect();
    parts.join(".")
}

fn listeners(root: &Path) -> Result<Vec<Option<IpAddr>>, Failure> {
    let mut found = Vec::new();
    for table in [LISTENERS, LISTENERS_V6] {
        let path = root.join(table);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if table == LISTENERS_V6 && error.kind() == io::ErrorKind::NotFound => {
                continue;
            }
            Err(error) => return Err(Failure::io(path.display(), &error)),
        };
        found.extend(text.lines().filter_map(listener));
    }
    Ok(found)
}

fn listener(line: &str) -> Option<Option<IpAddr>> {
    let mut fields = line.split_whitespace().skip(1);
    let (address, port) = fields.next()?.rsplit_once(':')?;
    (fields.nth(1) == Some(LISTENS) && port == format!("{PORT:04X}")).then(|| address_of(address))
}

fn address_of(hex: &str) -> Option<IpAddr> {
    let word = |at: usize| {
        hex.get(at..at + 8)
            .and_then(|word| u32::from_str_radix(word, 16).ok())
            .map(u32::to_ne_bytes)
    };
    match hex.len() {
        8 => word(0).map(|bytes| Ipv4Addr::from(bytes).into()),
        32 => {
            let mut bytes = [0_u8; 16];
            for (at, part) in bytes.chunks_exact_mut(4).enumerate() {
                part.copy_from_slice(&word(at * 8)?);
            }
            Some(Ipv6Addr::from(bytes).into())
        }
        _ => None,
    }
}

fn foreign(reason: &str) -> Failure {
    Failure::new(ERROR_FOREIGN, format!("MariaDB: {reason}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const V4_ANY: &str = "00000000";
    const V6_ANY: &str = "00000000000000000000000000000000";

    fn row(address: &str, port: &str, state: &str) -> String {
        format!("   1: {address}:{port} {address}:0000 {state} 00000000:00000000 00:00000000 0")
    }

    #[test]
    fn a_port_is_held_by_whoever_listens_on_it_and_not_by_a_connection_to_it() {
        assert_eq!(
            listener(&row(V4_ANY, "0CEA", "0A")),
            Some(Some(Ipv4Addr::UNSPECIFIED.into()))
        );
        assert_eq!(
            listener(&row(V6_ANY, "0CEA", "0A")),
            Some(Some(Ipv6Addr::UNSPECIFIED.into()))
        );
        assert_eq!(listener(&row("0000", "0CEA", "0A")), Some(None));
        for free in [
            "  sl  local_address rem_address   st tx_queue rx_queue".to_owned(),
            row(V4_ANY, "0CEB", "0A"),
            row(V4_ANY, "0CEA", "06"),
            String::new(),
        ] {
            assert_eq!(listener(&free), None, "{free}");
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(listeners(dir.path()).is_err());
        fs::create_dir_all(dir.path().join("proc/net")).unwrap();
        fs::write(dir.path().join(LISTENERS), "  sl  local_address\n").unwrap();
        assert!(listeners(dir.path()).unwrap().is_empty());
        fs::write(dir.path().join(LISTENERS_V6), row(V6_ANY, "0CEA", "0A")).unwrap();
        assert_eq!(listeners(dir.path()).unwrap().len(), 1);
    }

    #[test]
    fn an_address_is_read_in_the_byte_order_of_the_kernel() {
        let word = |bytes: [u8; 4]| format!("{:08X}", u32::from_ne_bytes(bytes));
        assert_eq!(
            address_of(&word([127, 0, 0, 1])),
            Some(Ipv4Addr::LOCALHOST.into())
        );
        let zeros = word([0; 4]).repeat(3);
        assert_eq!(
            address_of(&format!("{zeros}{}", word([0, 0, 0, 1]))),
            Some(Ipv6Addr::LOCALHOST.into())
        );
        let mapped = [
            word([0; 4]).repeat(2),
            word([0, 0, 255, 255]),
            word([127, 0, 0, 1]),
        ];
        let mapped = address_of(&mapped.concat()).unwrap();
        assert!(mapped.to_canonical().is_loopback());
    }

    #[test]
    fn data_the_package_would_move_away_is_foreign_by_the_rules_of_its_own_script() {
        let trixie = "1:11.8.9+ds-0+deb13u1";
        let cases: [(&[&str], &str, bool); 12] = [
            (&[], trixie, true),
            (&["ibdata1"], trixie, true),
            (&["debian-11.8.flag"], trixie, true),
            (&["debian-10.11.flag", "debian-11.8.flag"], trixie, true),
            (&["debian-5.7.flag"], trixie, true),
            (&["debian-11.8.flag"], "1:10.11.18-0+deb12u1", false),
            (&["debian-10.11.flag", "debian-12.3.flag"], trixie, false),
            (&["debian-11.10.flag"], trixie, false),
            (&["debian-8.0.flag"], trixie, false),
            (&["debian-5.7.flag", "undo_001"], trixie, false),
            (&["undo_001"], trixie, false),
            (&["debian-new.flag"], trixie, false),
        ];
        for (files, candidate, kept) in cases {
            let dir = tempfile::tempdir().unwrap();
            for file in files {
                fs::write(dir.path().join(file), "").unwrap();
            }
            let key = fits(dir.path(), candidate).map_err(|failure| failure.key);
            let expected = if kept {
                Ok(())
            } else {
                Err(ERROR_FOREIGN.to_owned())
            };
            assert_eq!(key, expected, "{files:?} {candidate}");
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(fits(&dir.path().join("none"), "?").is_ok());
        fs::write(dir.path().join("debian-11.8.flag"), "").unwrap();
        let unread = fits(dir.path(), "11").unwrap_err();
        assert_eq!(unread.key, ERROR_EXEC_FAILED);
    }
}
