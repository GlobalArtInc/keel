use std::collections::BTreeSet;

use keel::setup::{Fault, Setup};

use super::config::Connection;
use super::people::{Account, People};

const LOGIN: &str = "/proc/self/loginuid";
const ENVIRONMENT: &str = "/proc/self/environ";
const CONNECTION: &str = "SSH_CONNECTION=";
const PROCESSES: &str = "/proc";
const OF_SSHD: [&str; 2] = ["sshd", "sshd-session"];
const NO_SUCH_PROCESS: i32 = 3;

pub(super) struct Session {
    pub(super) connection: Connection,
    pub(super) is_of_root: bool,
}

impl Session {
    pub(super) fn own(setup: &Setup<'_>) -> Result<Option<Self>, Fault> {
        let environment = setup.text(ENVIRONMENT)?.unwrap_or_default();
        let mut given = environment.split('\0');
        let Some(connection) = given.find_map(|given| given.strip_prefix(CONNECTION)) else {
            return Ok(None);
        };
        let login = setup.text(LOGIN)?.unwrap_or_default();
        Ok(Some(Self {
            connection: Connection::between(connection).unwrap_or_else(Connection::usual),
            is_of_root: login.trim() == "0",
        }))
    }
}

pub(super) fn open_of<'a>(
    setup: &Setup<'_>,
    people: &'a People,
) -> Result<Vec<&'a Account>, Fault> {
    let mut users = BTreeSet::new();
    for process in setup.names(PROCESSES)? {
        if !process.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let status = match setup.text(&format!("{PROCESSES}/{process}/status")) {
            Err(Fault::Io { source, .. }) if source.raw_os_error() == Some(NO_SUCH_PROCESS) => None,
            status => status?,
        };
        users.extend(status.as_deref().and_then(user_of_sshd));
    }
    let clients = people.clients();
    Ok(clients
        .filter(|client| users.contains(&client.number))
        .collect())
}

fn user_of_sshd(status: &str) -> Option<u32> {
    let value = |name: &str| status.lines().find_map(|line| line.strip_prefix(name));
    let program = value("Name:")?.trim();
    let users = value("Uid:")?;
    match OF_SSHD.contains(&program) {
        true => users.split_whitespace().nth(1)?.parse().ok(),
        false => None,
    }
}
