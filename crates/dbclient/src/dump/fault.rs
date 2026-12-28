use std::os::unix::process::ExitStatusExt;

use keel_sdk::KeelError;
use rustix::process::Signal;

use super::process::Ended;
use super::program::{Signs, Tool};
use crate::api::Password;
use crate::error::{
    self, AUTH, BUSY, CONNECT, DENIED, DUMP_FAILED, DUMP_PROGRAM, DUMP_SPACE, DUMP_STOPPED,
    DUMP_TIMEOUT, DUMP_VERSION, NOT_FOUND, RESTORE_DENIED, RESTORE_FAILED, RESTORE_PROGRAM,
    RESTORE_SPACE, RESTORE_STOPPED, RESTORE_TIMEOUT, ROW_SECURITY, TLS,
};

const TOLD: usize = 1000;
pub(super) const CONNECTING: &str = "connection to server ";
const REFUSED: &str = " failed: ";
const FULL: &[&str] = &["No space left on device", "Disk quota exceeded"];
const SECURING: [&str; 2] = ["SSL", "certificate"];
const AT_THE_DOOR: [Signs; 3] = [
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
const WAITED: Signs = (BUSY, &["due to statement timeout", "due to lock timeout"]);
const BROKEN: Signs = (
    CONNECT,
    &[
        "server closed the connection",
        "SSL connection has been closed",
        "SSL SYSCALL error",
        "could not receive data from server",
        "terminating connection",
    ],
);

pub(super) static DUMP: Tool = Tool {
    name: "pg_dump",
    missing: DUMP_PROGRAM,
    stopped: DUMP_STOPPED,
    timeout: DUMP_TIMEOUT,
    space: DUMP_SPACE,
    failed: DUMP_FAILED,
    at_work: &[
        (ROW_SECURITY, &["row-level security policy"]),
        (DENIED, &["permission denied for "]),
        (DUMP_VERSION, &["server version mismatch"]),
        WAITED,
        BROKEN,
    ],
};

pub(super) static RESTORE: Tool = Tool {
    name: "pg_restore",
    missing: RESTORE_PROGRAM,
    stopped: RESTORE_STOPPED,
    timeout: RESTORE_TIMEOUT,
    space: RESTORE_SPACE,
    failed: RESTORE_FAILED,
    at_work: &[
        (
            RESTORE_DENIED,
            &["permission denied", "must be owner of", "must be superuser"],
        ),
        (RESTORE_SPACE, FULL),
        WAITED,
        BROKEN,
    ],
};

pub(super) fn of(tool: &Tool, ended: &Ended, password: &Password) -> KeelError {
    let key = if is_terminated(tool, ended) {
        tool.stopped
    } else {
        key(tool, &ended.said)
    };
    error::failure(key, detail(tool, ended, password))
}

pub(super) fn detail(tool: &Tool, ended: &Ended, password: &Password) -> String {
    let mut detail = if ended.said.is_empty() {
        "it said nothing".to_owned()
    } else {
        told(tool, &ended.said, password)
    };
    if let Some(status) = ended.status
        && (ended.said.is_empty() || status.signal().is_some())
    {
        detail = format!("{detail}; it ended with {status}");
    }
    match &ended.place {
        Some(place) => format!("{}: {detail}", told(tool, place, password)),
        None => detail,
    }
}

fn is_terminated(tool: &Tool, ended: &Ended) -> bool {
    let signal = ended.status.and_then(|status| status.signal());
    let terminated = format!("{}: terminated by user", tool.name);
    !ended.said.contains(&first_error(tool))
        && (signal == Some(Signal::TERM.as_raw())
            || ended.said.lines().next_back() == Some(terminated.as_str()))
}

pub(super) fn told(tool: &Tool, said: &str, password: &Password) -> String {
    let secret = password.expose();
    if !secret.is_empty() && said.contains(secret) {
        return format!(
            "the words of {} are withheld because they carry the password",
            tool.name
        );
    }
    let told = error_of(tool, said);
    let surplus = if told.starts_with(&first_error(tool)) {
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

fn first_error(tool: &Tool) -> String {
    format!("{}: error: ", tool.name)
}

fn error_of<'s>(tool: &Tool, said: &'s str) -> &'s str {
    said.find(&first_error(tool))
        .map_or(said, |first| &said[first..])
}

fn key(tool: &Tool, said: &str) -> &'static str {
    let error = error_of(tool, said);
    let words = error.strip_prefix(&first_error(tool)).unwrap_or(error);
    if words.starts_with(CONNECTING) {
        return words.lines().find_map(at_the_door).unwrap_or(CONNECT);
    }
    let first = words.lines().next().unwrap_or(words);
    if FULL.iter().any(|sign| first.contains(sign)) && !first.contains("ERROR:") {
        return tool.space;
    }
    find(tool.at_work, words).unwrap_or(tool.failed)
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

fn find(known: &[Signs], words: &str) -> Option<&'static str> {
    known
        .iter()
        .find(|(_, signs)| signs.iter().any(|sign| words.contains(sign)))
        .map(|(key, _)| *key)
}
