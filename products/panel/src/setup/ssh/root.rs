use keel::setup::{Fault, Setup};

use super::config::Connection;
use super::people::People;
use super::{FOR_A_QUESTION, ROOT, ROOT_LOGIN, keeps_root_out, listed};

const ID: &str = "id";
const SHADOW: &str = "/etc/shadow";
const PASSWORDS: &str = "passwordauthentication";
const QUESTIONS: &str = "kbdinteractiveauthentication";
const KEYS: &str = "pubkeyauthentication";
const KEY_FILES: &str = "authorizedkeysfile";
const KEYS_ELSEWHERE: [&str; 2] = ["authorizedkeyscommand", "trustedusercakeys"];
const METHODS: &str = "authenticationmethods";
const KINDS_OF_KEYS: [&str; 3] = ["ssh-", "ecdsa-", "sk-"];
const FORCED: &str = "command=";

pub(super) fn shut_out(
    setup: &Setup<'_>,
    answer: &str,
    people: &People,
    session: Option<&Connection>,
) -> Option<String> {
    let groups = match groups_of(setup, answer, people) {
        Ok(groups) => groups,
        Err(fault) => {
            let said = lines_of(answer, &["allowgroups", "denygroups"]);
            return Some(format!(
                "{said}, and nobody knows the groups of root ({fault})"
            ));
        }
    };
    let groups: Vec<&str> = groups.iter().map(String::as_str).collect();
    if let Some(keyword) = keeps_root_out(answer, &groups, session) {
        return Some(lines_of(answer, &[keyword]));
    }
    missing(setup, answer, people).map(|missing| {
        let said = lines_of(answer, &[ROOT_LOGIN, PASSWORDS]);
        format!("{said}, and root has {missing}")
    })
}

fn groups_of(setup: &Setup<'_>, answer: &str, people: &People) -> Result<Vec<String>, Fault> {
    let mut groups: Vec<String> = people
        .groups_by_name(ROOT)
        .into_iter()
        .map(str::to_owned)
        .collect();
    if !lines_of(answer, &["allowgroups", "denygroups"]).is_empty() {
        let names = setup.ask(ID, &["-G", "-n", "-z", ROOT], FOR_A_QUESTION)?;
        let names = names.whole()?.out;
        groups.extend(names.split_terminator('\0').map(str::to_owned));
    }
    Ok(groups)
}

fn missing(setup: &Setup<'_>, answer: &str, people: &People) -> Option<&'static str> {
    let says = |keyword| {
        let mut lines = answer.lines().filter_map(|line| line.split_once(' '));
        lines.find_map(|(known, value)| (known == keyword).then_some(value))
    };
    let is_on = |keyword| says(keyword) == Some("yes");
    let login = says(ROOT_LOGIN);
    let takes_passwords = login == Some("yes") && (is_on(PASSWORDS) || is_on(QUESTIONS));
    let mut ways = Vec::new();
    if is_on(KEYS) && has_a_key(setup, says, people) {
        ways.push("publickey");
    }
    if takes_passwords && has_a_password(setup) {
        ways.extend(is_on(PASSWORDS).then_some("password"));
        ways.extend(is_on(QUESTIONS).then_some("keyboard-interactive"));
    }
    ways.extend(is_on("gssapiauthentication").then_some("gssapi-with-mic"));
    ways.extend(is_on("hostbasedauthentication").then_some("hostbased"));
    if login == Some("forced-commands-only") {
        ways.clear();
    }
    let is_way = |method: &str| ways.iter().any(|way| method.split(':').next() == Some(way));
    let is_open = match says(METHODS) {
        None | Some("any") => !ways.is_empty(),
        Some(lists) => lists
            .split_whitespace()
            .any(|list| list.split(',').all(is_way)),
    };
    match (is_open, takes_passwords) {
        (true, _) => None,
        (false, true) => Some("no key and no password they take"),
        (false, false) => Some("no key they take"),
    }
}

fn has_a_key<'a>(
    setup: &Setup<'_>,
    says: impl Fn(&'static str) -> Option<&'a str>,
    people: &People,
) -> bool {
    let is_named = |keyword: &&'static str| says(keyword).is_some_and(|value| value != "none");
    if KEYS_ELSEWHERE.iter().any(is_named) {
        return true;
    }
    let home = people.home_of(ROOT).unwrap_or_default();
    let files = says(KEY_FILES).unwrap_or_default().split_whitespace();
    files.filter(|file| *file != "none").any(|file| {
        let file = file
            .replace("%%", "\0")
            .replace("%h", &home)
            .replace("%u", ROOT)
            .replace("%U", "0")
            .replace('\0', "%");
        let file = match file.starts_with('/') {
            true => file,
            false => format!("{home}/{file}"),
        };
        let text = setup.text(&file).ok().flatten().unwrap_or_default();
        text.lines().any(lets_in)
    })
}

fn lets_in(line: &str) -> bool {
    let line = line.trim();
    let mut options = String::new();
    for word in line.split_whitespace() {
        if KINDS_OF_KEYS.iter().any(|kind| word.starts_with(kind)) {
            return !line.starts_with('#') && !options.to_ascii_lowercase().contains(FORCED);
        }
        options.push_str(word);
    }
    false
}

fn has_a_password(setup: &Setup<'_>) -> bool {
    let shadow = setup.text(SHADOW).ok().flatten().unwrap_or_default();
    let mut lines = shadow.lines().map(|line| line.split(':'));
    let password = lines.find_map(|mut fields| match fields.next() {
        Some(ROOT) => fields.next(),
        _ => None,
    });
    password.is_some_and(|password| !password.is_empty() && !password.starts_with(['!', '*']))
}

fn lines_of(answer: &str, keywords: &[&str]) -> String {
    let is_asked = |line: &&str| {
        let keyword = line.split(' ').next().unwrap_or_default();
        keywords.contains(&keyword)
    };
    listed(&answer.lines().filter(is_asked).collect::<Vec<_>>())
}
