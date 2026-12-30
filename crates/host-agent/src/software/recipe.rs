use std::time::Duration;

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use super::catalogue::{PODMAN, Presence, Program, Recipe};
use super::keel;
use crate::policy::Policy;
use crate::process;
use crate::protocol::{
    ERROR_CONFLICT, ERROR_EXEC_FAILED, ERROR_FOREIGN, ERROR_POLICY, ERROR_UNAVAILABLE,
    ERROR_UNSUPPORTED, Failure,
};

const ANSWER_LIMIT: usize = 16 * 1024;
const WRONG_USAGE: i32 = 2;

impl Recipe {
    fn check(self) -> &'static [&'static str] {
        match self {
            Self::Containers => &["containers", "setup", "--check", "--json"],
            Self::Dns => &["dns", "setup", "--turn-on", "--check", "--json"],
            Self::Ftp => &["panel", "setup", "ftp", "--turn-on", "--check", "--json"],
            Self::Guard => &["guard", "setup", "--check", "--json"],
            Self::Mail => &["panel", "setup", "mail", "--turn-on", "--check", "--json"],
            Self::Ssh => &["panel", "setup", "ssh", "--check", "--json"],
            Self::Web => &["panel", "setup", "web", "--turn-on", "--check", "--json"],
        }
    }

    pub(super) fn before(self, packages: &[&str]) -> Option<&'static [&'static str]> {
        match self {
            Self::Containers if packages.contains(&PODMAN) => {
                Some(&["containers", "setup", "--close-storage"])
            }
            Self::Mail => Some(&["panel", "setup", "mail", "--before-packages"]),
            Self::Containers | Self::Dns | Self::Ftp | Self::Guard | Self::Ssh | Self::Web => None,
        }
    }

    pub(super) fn setup(self) -> &'static [&'static str] {
        match self {
            Self::Containers => &["containers", "setup"],
            Self::Dns => &["dns", "setup", "--turn-on"],
            Self::Ftp => &["panel", "setup", "ftp", "--turn-on"],
            Self::Guard => &["guard", "setup"],
            Self::Mail => &["panel", "setup", "mail", "--turn-on"],
            Self::Ssh => &["panel", "setup", "ssh"],
            Self::Web => &["panel", "setup", "web", "--turn-on"],
        }
    }
}

#[derive(Debug)]
pub(super) struct Checked {
    pub(super) facts: Value,
    pub(super) notes: String,
    pub(super) refusal: Option<Failure>,
    pub(super) changes: Vec<String>,
    found: Vec<String>,
    packages: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Told {
    found: Vec<String>,
    packages: Vec<String>,
    changes: Vec<String>,
    #[serde(deserialize_with = "stated")]
    refusal: Option<Failure>,
}

fn stated<'de, D>(deserializer: D) -> Result<Option<Failure>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::deserialize(deserializer)
}

pub(super) fn check(policy: &Policy, recipe: Recipe, limit: Duration) -> Result<Checked, Failure> {
    let program = keel(policy)?;
    let argv = recipe.check();
    let output = process::tool(&program, argv, &[], limit)?;
    if output.status.code() == Some(WRONG_USAGE) {
        return Err(Failure::new(
            ERROR_UNSUPPORTED,
            format!("this build of Keel has no command keel {}", argv.join(" ")),
        ));
    }
    let output = process::checked(&program, output)?;
    let notes = String::from_utf8_lossy(&output.stderr).into_owned();
    read(recipe, &output.stdout, notes)
}

fn read(recipe: Recipe, answer: &[u8], notes: String) -> Result<Checked, Failure> {
    let unfit = |what: String| {
        Failure::new(
            ERROR_EXEC_FAILED,
            format!("keel {} answered {what}", recipe.check().join(" ")),
        )
    };
    if answer.len() > ANSWER_LIMIT {
        return Err(unfit(format!("more than {ANSWER_LIMIT} bytes")));
    }
    let facts: Value = serde_json::from_slice(answer)
        .map_err(|error| unfit(format!("something else than one JSON value: {error}")))?;
    let told = Told::deserialize(&facts)
        .map_err(|error| unfit(format!("JSON of another shape: {error}")))?;
    Ok(Checked {
        facts,
        notes,
        refusal: told.refusal,
        changes: told.changes,
        found: told.found,
        packages: told.packages,
    })
}

impl Checked {
    pub(super) fn refused(&self) -> Option<Failure> {
        let refusal = self.refusal.as_ref()?;
        let key = match refusal.key.as_str() {
            "policy" | "policy_not_plain" | "section" | "policy_layout" | "new_policy"
            | "no_uid_range" => ERROR_POLICY,
            "not_debian" => ERROR_UNSUPPORTED,
            "no_docker" => ERROR_UNAVAILABLE,
            _ => ERROR_FOREIGN,
        };
        Some(Failure::new(key, refusal.detail.clone()))
    }

    pub(super) fn packages(&self, program: &'static Program) -> Result<Vec<&'static str>, Failure> {
        let mut packages = Vec::with_capacity(self.packages.len());
        for named in &self.packages {
            let known = program
                .packages
                .iter()
                .copied()
                .find(|package| *package == named.as_str())
                .ok_or_else(|| {
                    Failure::new(
                        ERROR_CONFLICT,
                        format!(
                            "the check of {} names the package {named:?}, which is not one of its own",
                            program.title
                        ),
                    )
                })?;
            if !packages.contains(&known) {
                packages.push(known);
            }
        }
        Ok(packages)
    }

    pub(super) fn presence(&self) -> Presence {
        if self.refusal.is_none() && self.changes.is_empty() {
            Presence::Installed
        } else if self.found.is_empty() {
            Presence::Absent
        } else {
            Presence::Partial
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::catalogue::program;
    use super::*;

    fn told(packages: &[&str], refusal: &Value) -> Vec<u8> {
        json!({
            "found": [],
            "packages": packages,
            "changes": ["install"],
            "refusal": refusal,
            "later": 1,
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn an_answer_that_is_cut_short_or_does_not_say_whether_it_refuses_is_not_taken() {
        let whole = told(&["podman"], &Value::Null);
        assert!(read(Recipe::Containers, &whole, String::new()).is_ok());
        let silent = br#"{"found":[],"packages":[],"changes":[]}"#.to_vec();
        let twice = [whole.as_slice(), whole.as_slice()].concat();
        let long = [whole.as_slice(), &[b' '; ANSWER_LIMIT]].concat();
        for answer in [whole[1..].to_vec(), Vec::new(), silent, twice, long] {
            let failure = read(Recipe::Containers, &answer, String::new()).unwrap_err();
            assert_eq!(failure.key, ERROR_EXEC_FAILED, "{}", failure.detail);
        }
    }

    #[test]
    fn a_refusal_of_the_check_ends_a_job_with_a_key_of_the_host_and_its_own_words() {
        for (key, expected) in [
            ("policy_layout", ERROR_POLICY),
            ("no_uid_range", ERROR_POLICY),
            ("not_debian", ERROR_UNSUPPORTED),
            ("no_docker", ERROR_UNAVAILABLE),
            ("open_storage", ERROR_FOREIGN),
            ("own_vsftpd_conf", ERROR_FOREIGN),
            ("invented_later", ERROR_FOREIGN),
        ] {
            let refusal = json!({ "key": key, "detail": "words" });
            let checked = read(Recipe::Containers, &told(&[], &refusal), String::new()).unwrap();
            assert_eq!(checked.refused(), Some(Failure::new(expected, "words")));
        }
        let checked = read(Recipe::Containers, &told(&[], &Value::Null), String::new()).unwrap();
        assert_eq!(checked.refused(), None);
    }

    #[test]
    fn only_packages_of_the_catalogue_are_taken_from_the_check_and_each_once() {
        let containers = program("containers").unwrap();
        let named = |packages: &[&str]| {
            let checked = read(
                Recipe::Containers,
                &told(packages, &Value::Null),
                String::new(),
            )
            .unwrap();
            checked.packages(containers)
        };
        assert_eq!(
            named(&["nftables", "podman", "nftables"]).unwrap(),
            ["nftables", "podman"]
        );
        for foreign in ["docker-ce", "podman-", "podman=5.4", "./podman.deb"] {
            let failure = named(&["podman", foreign]).unwrap_err();
            assert_eq!(failure.key, ERROR_CONFLICT, "{foreign}");
            assert!(failure.detail.contains(foreign), "{}", failure.detail);
        }
    }
}
