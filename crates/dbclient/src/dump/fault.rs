use keel_sdk::KeelError;

use super::process::Ended;
use crate::api::Password;
use crate::error::{
    self, AUTH, BUSY, CONNECT, DENIED, DUMP_FAILED, DUMP_SPACE, DUMP_VERSION, NOT_FOUND,
    ROW_SECURITY, TLS,
};

const TOLD: usize = 1000;
const FIRST_ERROR: &str = "pg_dump: error: ";
const CONNECTING: &str = "connection to server ";
const HIDDEN: &str = "the words of pg_dump are withheld because they carry the password";
const FULL: [&str; 2] = ["No space left on device", "Disk quota exceeded"];
const AT_THE_DOOR: [(&str, &[&str]); 4] = [
    (
        AUTH,
        &[
            "authentication failed",
            "authentication method",
            "no password supplied",
            "no pg_hba.conf entry",
        ],
    ),
    (DENIED, &["permission denied for database"]),
    (
        TLS,
        &[
            "SSL error",
            "SSL SYSCALL error",
            "support SSL",
            "certificate",
        ],
    ),
    (NOT_FOUND, &["does not exist"]),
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
    if ended.said.is_empty() {
        return error::failure(
            DUMP_FAILED,
            format!("it ended with {} and said nothing", ended.status),
        );
    }
    error::failure(key(error_of(&ended.said)), told(&ended.said, password))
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
        return find(&AT_THE_DOOR, words).unwrap_or(CONNECT);
    }
    let first = words.lines().next().unwrap_or(words);
    if FULL.iter().any(|sign| first.contains(sign)) && !first.contains("ERROR:") {
        return DUMP_SPACE;
    }
    find(&AT_WORK, words).unwrap_or(DUMP_FAILED)
}

fn find(known: &[(&'static str, &[&str])], words: &str) -> Option<&'static str> {
    known
        .iter()
        .find(|(_, signs)| signs.iter().any(|sign| words.contains(sign)))
        .map(|(key, _)| *key)
}
