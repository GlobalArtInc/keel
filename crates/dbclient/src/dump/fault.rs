use std::os::unix::process::ExitStatusExt;

use keel_sdk::KeelError;
use rustix::process::Signal;

use super::process::Ended;
use crate::api::Password;
use crate::error::{
    self, AUTH, BUSY, CONNECT, DENIED, DUMP_FAILED, DUMP_SPACE, DUMP_STOPPED, DUMP_VERSION,
    NOT_FOUND, ROW_SECURITY, TLS,
};

const TOLD: usize = 1000;
const FIRST_ERROR: &str = "pg_dump: error: ";
const CONNECTING: &str = "connection to server ";
const REFUSED: &str = " failed: ";
const TERMINATED: &str = "pg_dump: terminated by user";
const HIDDEN: &str = "the words of pg_dump are withheld because they carry the password";
const FULL: [&str; 2] = ["No space left on device", "Disk quota exceeded"];
const SECURING: [&str; 2] = ["SSL", "certificate"];
const AT_THE_DOOR: [(&str, &[&str]); 3] = [
    (
        AUTH,
        &[
            "authentication failed",
            "authentication method",
            "no password supplied",
            "no pg_hba.conf entry",
            "pg_hba.conf rejects connection",
            "is not permitted to log in",
            "requires a valid client certificate",
            "role \"\" does not exist",
        ],
    ),
    (DENIED, &["permission denied for database"]),
    (NOT_FOUND, &["database \"\" does not exist"]),
];
const AT_WORK: [(&str, &[&str]); 5] = [
    (ROW_SECURITY, &["row-level security policy"]),
    (DENIED, &["permission denied for "]),
    (DUMP_VERSION, &["server version mismatch"]),
    (BUSY, &["due to statement timeout", "due to lock timeout"]),
    (
        CONNECT,
        &[
            "server closed the connection",
            "SSL connection has been closed",
            "SSL SYSCALL error",
            "could not receive data from server",
            "terminating connection",
        ],
    ),
];

pub(super) fn of(ended: &Ended, password: &Password) -> KeelError {
    let mut detail = if ended.said.is_empty() {
        "it said nothing".to_owned()
    } else {
        told(&ended.said, password)
    };
    if ended.said.is_empty() || ended.status.signal().is_some() {
        detail = format!("{detail}; it ended with {}", ended.status);
    }
    let key = if is_terminated(ended) {
        DUMP_STOPPED
    } else {
        key(error_of(&ended.said))
    };
    error::failure(key, detail)
}

fn is_terminated(ended: &Ended) -> bool {
    !ended.said.contains(FIRST_ERROR)
        && (ended.status.signal() == Some(Signal::TERM.as_raw())
            || ended.said.lines().next_back() == Some(TERMINATED))
}

pub(super) fn told(said: &str, password: &Password) -> String {
    let secret = password.expose();
    if !secret.is_empty() && said.contains(secret) {
        return HIDDEN.to_owned();
    }
    let told = error_of(said);
    let surplus = if told.starts_with(FIRST_ERROR) {
        0
    } else {
        told.chars().count().saturating_sub(TOLD)
    };
    told.chars()
        .skip(surplus)
        .take(TOLD)
        .map(|letter| if letter.is_control() { ' ' } else { letter })
        .collect()
}

fn error_of(said: &str) -> &str {
    said.find(FIRST_ERROR).map_or(said, |first| &said[first..])
}

fn key(error: &str) -> &'static str {
    let words = error.strip_prefix(FIRST_ERROR).unwrap_or(error);
    if words.starts_with(CONNECTING) {
        return words.lines().find_map(at_the_door).unwrap_or(CONNECT);
    }
    let first = words.lines().next().unwrap_or(words);
    if FULL.iter().any(|sign| first.contains(sign)) && !first.contains("ERROR:") {
        return DUMP_SPACE;
    }
    find(&AT_WORK, words).unwrap_or(DUMP_FAILED)
}

fn at_the_door(line: &str) -> Option<&'static str> {
    let (_, reason) = line.strip_prefix(CONNECTING)?.split_once(REFUSED)?;
    let opening = reason.split(['"', ':']).next().unwrap_or(reason);
    if SECURING.iter().any(|sign| opening.contains(sign)) {
        return Some(TLS);
    }
    find(&AT_THE_DOOR, &unnamed(reason))
}

fn unnamed(reason: &str) -> String {
    match (reason.find('"'), reason.rfind('"')) {
        (Some(first), Some(last)) => {
            format!("{}\"\"{}", &reason[..first], &reason[last + 1..])
        }
        _ => reason.to_owned(),
    }
}

fn find(known: &[(&'static str, &[&str])], words: &str) -> Option<&'static str> {
    known
        .iter()
        .find(|(_, signs)| signs.iter().any(|sign| words.contains(sign)))
        .map(|(key, _)| *key)
}
