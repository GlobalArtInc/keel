use std::ops::RangeInclusive;
use std::time::Duration;

use keel::prelude::*;
use keel::setup::{Fault, Setup};
use keel::types::without_value;

pub const DROP_IN: &str = "/etc/ssh/sshd_config.d/keel-panel-access.conf";
pub const TEXT: &str = include_str!("keel-panel-access.conf");
const EARLIER_TEXTS: [&str; 0] = [];
pub const CLIENTS: &str = "keel-panel-clients";
pub const SHELL: &str = "keel-panel-shell";
const SUDO: &str = "sudo";
const FOR_A_QUESTION: Duration = Duration::from_secs(20);
const SESSION_MEMORY_MB: RangeInclusive<u64> = 64..=1024 * 1024;
const SESSION_TASKS: RangeInclusive<u64> = 16..=65_536;
const OF_ADMINISTRATORS: [&str; 11] = [
    "adm",
    "admin",
    "disk",
    "docker",
    "incus-admin",
    "libvirt",
    "lxd",
    "root",
    "shadow",
    "sudo",
    "wheel",
];

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(crate = "keel::sdk::serde", deny_unknown_fields)]
pub struct Class {
    shell: Shell,
    #[serde(default = "memory_by_default")]
    session_memory_mb: u64,
    #[serde(default = "tasks_by_default")]
    session_tasks: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(crate = "keel::sdk::serde", rename_all = "lowercase")]
enum Shell {
    Allow,
    Refuse,
}

fn memory_by_default() -> u64 {
    1024
}

fn tasks_by_default() -> u64 {
    100
}

impl Class {
    pub fn of(class: &Value) -> Result<Self, String> {
        let class = Self::deserialize(class).map_err(|error| without_value(&error))?;
        for (name, value, range) in [
            (
                "session_memory_mb",
                class.session_memory_mb,
                SESSION_MEMORY_MB,
            ),
            ("session_tasks", class.session_tasks, SESSION_TASKS),
        ] {
            if !range.contains(&value) {
                let (least, most) = range.into_inner();
                return Err(format!("{name} is not between {least} and {most}"));
            }
        }
        Ok(class)
    }

    pub fn is_shell_allowed(&self) -> bool {
        self.shell == Shell::Allow
    }

    pub(crate) fn of_a_session(&self) -> String {
        format!(
            "[Slice]\nMemoryMax={}M\nTasksMax={}\n",
            self.session_memory_mb, self.session_tasks
        )
    }
}

pub fn is_of_keel(content: &[u8]) -> bool {
    let mut texts = [TEXT].into_iter().chain(EARLIER_TEXTS);
    texts.any(|text| text.as_bytes() == content)
}

pub fn for_the_account(has_shell: bool) -> Vec<(String, String)> {
    let mut ours: Vec<(String, String)> = Vec::new();
    let mut is_met = false;
    for (keyword, value) in TEXT.lines().filter_map(|line| line.trim().split_once(' ')) {
        if keyword == "Match" {
            let group = value.strip_prefix("Group ");
            is_met = group == Some(CLIENTS) || (has_shell && group == Some(SHELL));
            continue;
        }
        let keyword = keyword.to_ascii_lowercase();
        if is_met && ours.iter().all(|(known, _)| *known != keyword) {
            ours.push((keyword, value.to_owned()));
        }
    }
    ours
}

pub fn overruled<'a>(answer: &str, ours: &'a [(String, String)]) -> Option<&'a str> {
    let is_said = |line: &str| answer.lines().any(|said| said == line);
    let mut ours = ours.iter();
    let other = ours.find(|(keyword, value)| !is_said(&format!("{keyword} {value}")));
    other.map(|(keyword, _)| keyword.as_str())
}

pub fn is_group_of_administrators(name: &str, number: u32) -> bool {
    number == 0 || OF_ADMINISTRATORS.contains(&name)
}

pub fn may_command(setup: &Setup<'_>, name: &str) -> Result<Option<String>, Fault> {
    if !setup.has(SUDO) {
        return Ok(None);
    }
    let answer = setup.ask(SUDO, &["-n", "-l", "-U", name], FOR_A_QUESTION)?;
    let refusal = format!("User {name} is not allowed to run sudo on ");
    let mut lines = answer.out.trim().lines();
    let first = lines.next().unwrap_or_default();
    Ok(
        match first.starts_with(&refusal) && lines.next().is_none() {
            true => None,
            false => {
                Some("may run commands by sudo, or sudo does not say that it may not".to_owned())
            }
        },
    )
}

pub fn is_likely_from(place: &str, is_allowed: bool) -> bool {
    is_allowed || place == "*"
}

pub fn shut_by(
    answer: &str,
    name: &str,
    groups: &[&str],
    is_from: impl Fn(&str, bool) -> bool,
) -> Option<&'static str> {
    let listed = |list: &'static str| {
        let lines = answer
            .lines()
            .filter_map(move |line| line.strip_prefix(list));
        let lines = lines.filter(|rest| rest.starts_with(' '));
        lines.flat_map(str::split_whitespace).collect::<Vec<_>>()
    };
    let is_met = |pattern: &str, text: &str| fits(pattern.as_bytes(), text.as_bytes());
    let is_user = |pattern: &&str, is_allowed: bool| match pattern.rsplit_once('@') {
        Some((user, place)) => is_met(user, name) && is_from(place, is_allowed),
        None => is_met(pattern, name),
    };
    let is_group = |pattern: &&str| groups.iter().any(|group| is_met(pattern, group));
    if listed("denyusers")
        .iter()
        .any(|pattern| is_user(pattern, false))
    {
        return Some("denyusers");
    }
    let users = listed("allowusers");
    if !users.is_empty() && !users.iter().any(|pattern| is_user(pattern, true)) {
        return Some("allowusers");
    }
    if listed("denygroups").iter().any(is_group) {
        return Some("denygroups");
    }
    let allowed = listed("allowgroups");
    (!allowed.is_empty() && !allowed.iter().any(is_group)).then_some("allowgroups")
}

pub fn fits(pattern: &[u8], text: &[u8]) -> bool {
    match (pattern, text) {
        ([], []) => true,
        ([b'*', rest @ ..], _) => {
            fits(rest, text) || matches!(text, [_, after @ ..] if fits(pattern, after))
        }
        ([b'?', rest @ ..], [_, after @ ..]) => fits(rest, after),
        ([wanted, rest @ ..], [found, after @ ..]) => wanted == found && fits(rest, after),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_class_says_whether_a_shell_is_allowed_and_what_a_session_may_take() {
        let plain = Class::of(&json!({ "shell": "allow" })).unwrap();
        assert!(plain.is_shell_allowed());
        assert_eq!(
            plain.of_a_session(),
            "[Slice]\nMemoryMax=1024M\nTasksMax=100\n"
        );
        let refused = json!({ "shell": "refuse", "session_memory_mb": 64, "session_tasks": 16 });
        let refused = Class::of(&refused).unwrap();
        assert!(!refused.is_shell_allowed());
        assert_eq!(
            refused.of_a_session(),
            "[Slice]\nMemoryMax=64M\nTasksMax=16\n"
        );
        for class in [
            json!({}),
            json!(null),
            json!({ "shell": "yes" }),
            json!({ "shell": "allow", "ports": true }),
            json!({ "shell": "allow", "session_memory_mb": 63 }),
            json!({ "shell": "allow", "session_tasks": 15 }),
            json!({ "shell": "allow", "session_tasks": "100" }),
        ] {
            assert!(Class::of(&class).is_err(), "{class}");
        }
    }

    #[test]
    fn an_account_with_a_shell_meets_the_block_of_the_shell_first() {
        let value = |has_shell, keyword: &str| {
            let ours = for_the_account(has_shell);
            let found = ours.into_iter().find(|(known, _)| known == keyword);
            found.unwrap().1
        };
        let keys = "/var/lib/keel-access/keys/%u";
        for (has_shell, root, command, terminal) in [
            (
                false,
                "/var/lib/keel-access/roots/%u",
                "internal-sftp -u 0022",
                "no",
            ),
            (true, "none", "none", "yes"),
        ] {
            assert_eq!(value(has_shell, "chrootdirectory"), root);
            assert_eq!(value(has_shell, "forcecommand"), command);
            assert_eq!(value(has_shell, "permittty"), terminal);
            assert_eq!(value(has_shell, "authorizedkeysfile"), keys);
            assert_eq!(value(has_shell, "disableforwarding"), "yes");
        }
        let ours = for_the_account(false);
        let lines: Vec<String> = ours.iter().map(|(a, b)| format!("{a} {b}")).collect();
        assert_eq!(overruled(&lines.join("\n"), &ours), None);
        let other = lines
            .join("\n")
            .replace("disableforwarding yes", "disableforwarding no");
        assert_eq!(overruled(&other, &ours), Some("disableforwarding"));
    }
}
