use std::process::Output;

use serde::{Deserialize, Serialize};

pub(super) const ENVIRONMENT: [(&str, &str); 2] = [
    ("DEBIAN_FRONTEND", "noninteractive"),
    ("UCF_FORCE_CONFFOLD", "1"),
];
pub(super) const UPDATE: [&str; 2] = ["update", "--quiet"];
pub(super) const CONFIGURE: [&str; 4] = ["--force-confdef", "--force-confold", "--configure", "-a"];
pub(super) const SHOW: [&str; 2] = [
    "--show",
    "--showformat=${Package}\\t${db:Status-Abbrev}\\t${Version}\\n",
];
pub(super) const SIMULATE: &str = "--simulate";
pub(super) const PRINT_URIS: &str = "--print-uris";
const COMMON: [&str; 11] = [
    "--yes",
    "--quiet",
    "--fix-broken",
    "-o",
    "APT::Cmd::Pattern-Only=true",
    "-o",
    "Dpkg::Use-Pty=0",
    "-o",
    "Dpkg::Options::=--force-confdef",
    "-o",
    "Dpkg::Options::=--force-confold",
];
const NO_RECOMMENDS: &str = "--no-install-recommends";
const REINSTALL: &str = "--reinstall";
const NO_REMOVE: &str = "--no-remove";
const REMOVE_ALONE: [&str; 4] = [
    "-o",
    "APT::Get::Purge=false",
    "-o",
    "APT::Get::AutomaticRemove=false",
];

const HELD_BY: &str = "held by process ";
const WITH_PID: &str = "with pid ";
const LOCK_WORDS: [&str; 3] = [
    "Could not get lock ",
    "Unable to acquire the dpkg frontend lock",
    "lock was locked by ",
];
const LOCK_NOTES: [&str; 2] = [
    "Note: removing the lock file is always wrong",
    "and the entire system. See <",
];
const COMPLAINTS: [&str; 2] = ["E: ", "W: "];
const NOT_FETCHED: [&str; 3] = [
    "Failed to fetch ",
    "Unable to fetch some archives",
    "Some index files failed to download",
];
const DISK_FULL: &str = "No space left on device";
const FAILED_PACKAGES: &str = "Errors were encountered while processing:";
const HOLDER_NAME_LIMIT: usize = 64;
const REASON_LINES: usize = 8;
const TAIL_LINES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Action {
    Install,
    Remove,
}

impl Action {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Remove => "remove",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Request {
    pub(super) packages: Vec<String>,
    pub(super) anew: bool,
}

pub(super) fn change(action: Action, extra: &[&str], request: &Request) -> Vec<String> {
    let guard: &[&str] = match action {
        Action::Install => &[NO_RECOMMENDS],
        Action::Remove => &REMOVE_ALONE,
    };
    std::iter::once(action.as_str())
        .chain(COMMON)
        .chain(guard.iter().copied())
        .chain(extra.iter().copied())
        .chain(request.anew.then_some(REINSTALL))
        .map(str::to_owned)
        .chain(request.packages.iter().cloned())
        .collect()
}

pub(super) fn real(action: Action, request: &Request) -> Vec<String> {
    match action {
        Action::Install => change(action, &[NO_REMOVE], request),
        Action::Remove => change(action, &[], request),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Unpacked {
    pub(super) name: String,
    pub(super) from: Option<String>,
    pub(super) to: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) unpacked: Vec<Unpacked>,
    pub(super) removed: Vec<String>,
}

pub(super) fn plan(text: &str) -> Result<Plan, String> {
    let mut plan = Plan::default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Inst ") {
            plan.unpacked.push(
                unpacked(rest).ok_or_else(|| format!("apt-get answered a plan line {line:?}"))?,
            );
        } else if let Some(rest) = line
            .strip_prefix("Remv ")
            .or_else(|| line.strip_prefix("Purg "))
        {
            plan.removed.push(bare_name(
                rest.split_whitespace()
                    .next()
                    .ok_or_else(|| format!("apt-get answered a plan line {line:?}"))?,
            ));
        }
    }
    Ok(plan)
}

fn unpacked(rest: &str) -> Option<Unpacked> {
    let (name, rest) = rest.split_once(' ')?;
    let (from, rest) = match rest.strip_prefix('[') {
        Some(held) => {
            let (version, rest) = held.split_once("] ")?;
            (Some(version.to_owned()), rest)
        }
        None => (None, rest),
    };
    let to = rest
        .strip_prefix('(')?
        .split([' ', ')'])
        .next()
        .filter(|version| !version.is_empty())?;
    Some(Unpacked {
        name: bare_name(name),
        from,
        to: to.to_owned(),
    })
}

fn bare_name(name: &str) -> String {
    name.split_once(':')
        .map_or(name, |(name, _architecture)| name)
        .to_owned()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Sizes {
    pub(super) download: u64,
    pub(super) unpacked: u64,
}

pub(super) fn sizes(text: &str) -> Result<Sizes, String> {
    let mut sizes = Sizes::default();
    for line in text.lines() {
        let (slot, size) = if let Some(rest) = line.strip_prefix("Need to get ") {
            let size = rest.split_once(" of archives").map(|(size, _)| size);
            (
                &mut sizes.download,
                size.map(|size| size.split('/').next().unwrap_or(size)),
            )
        } else if let Some(rest) = line.strip_prefix("After this operation, ") {
            if rest.contains("disk space will be freed") {
                continue;
            }
            (
                &mut sizes.unpacked,
                rest.split_once(" of additional disk space")
                    .map(|(size, _)| size),
            )
        } else {
            continue;
        };
        *slot = size
            .and_then(bytes)
            .ok_or_else(|| format!("apt-get answered a size {line:?}"))?;
    }
    Ok(sizes)
}

fn bytes(text: &str) -> Option<u64> {
    let (number, unit) = text.trim().split_once(' ')?;
    let factor: f64 = match unit {
        "B" => 1.0,
        "kB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    let number: f64 = number.replace(',', "").parse().ok()?;
    (number.is_finite() && number >= 0.0).then(|| (number * factor).ceil() as u64)
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct Holder {
    pub(crate) pid: Option<u32>,
    pub(crate) name: Option<String>,
}

impl std::fmt::Display for Holder {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.name, self.pid) {
            (Some(name), Some(pid)) => write!(formatter, "{name}, process {pid}"),
            (Some(name), None) => formatter.write_str(name),
            (None, Some(pid)) => write!(formatter, "process {pid}"),
            (None, None) => formatter.write_str("another program"),
        }
    }
}

pub(super) fn locked(output: &Output) -> Option<Holder> {
    if output.status.success() {
        return None;
    }
    let text = [&output.stderr, &output.stdout].map(|bytes| String::from_utf8_lossy(bytes));
    let mut lines = text.iter().flat_map(|text| text.lines());
    let mut found = None;
    for holder in lines.by_ref().filter_map(holder) {
        if holder.pid.is_some() {
            return Some(holder);
        }
        found = Some(holder);
    }
    found
}

pub(super) fn holder(line: &str) -> Option<Holder> {
    if !LOCK_WORDS.iter().any(|words| line.contains(words)) {
        return None;
    }
    let rest = [HELD_BY, WITH_PID]
        .iter()
        .find_map(|words| line.split_once(words).map(|(_, rest)| rest))
        .unwrap_or_default();
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let name = rest[digits..]
        .trim_start()
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(')'))
        .map(|(name, _)| name.chars().take(HOLDER_NAME_LIMIT).collect::<String>())
        .filter(|name| !name.is_empty());
    Some(Holder {
        pid: rest[..digits].parse().ok(),
        name,
    })
}

pub(super) fn about_lock(line: &str) -> bool {
    LOCK_NOTES.iter().any(|note| line.starts_with(note)) || holder(line).is_some()
}

pub(super) fn not_fetched(output: &Output) -> bool {
    let text = [&output.stderr, &output.stdout].map(|bytes| String::from_utf8_lossy(bytes));
    let complaints = |words: &str| {
        text.iter()
            .flat_map(|text| text.lines())
            .filter(|line| COMPLAINTS.iter().any(|head| line.starts_with(head)))
            .any(|line| line.contains(words))
    };
    NOT_FETCHED.into_iter().any(complaints) && !complaints(DISK_FULL)
}

pub(super) fn reason(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines: Vec<&str> = Vec::new();
    let mut packages = false;
    for line in stderr.lines().chain(stdout.lines()) {
        let failed = packages && line.starts_with(' ');
        packages = line == FAILED_PACKAGES || failed;
        if packages || line.starts_with("E: ") || line.starts_with("dpkg: error") {
            lines.push(line.trim());
        }
    }
    lines.truncate(REASON_LINES);
    if lines.is_empty() {
        lines = stderr
            .lines()
            .chain(stdout.lines())
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        lines = lines.split_off(lines.len().saturating_sub(TAIL_LINES));
    }
    if lines.is_empty() {
        output.status.to_string()
    } else {
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    use super::*;

    fn failed(stderr: &str, stdout: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(100 << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn a_plan_tells_a_new_package_an_upgrade_and_a_removal() {
        let text = "Reading package lists...\nThe following NEW packages will be installed:\n  php-curl\n5 upgraded, 1 newly installed, 1 to remove and 0 not upgraded.\nRemv shop-app [1]\nPurg old:arm64 [2]\nInst libcurl4t64 (8.14.1-2+deb13u7 Debian:13.8/stable, Debian-Security:13/stable-security [arm64])\nInst php8.4-common [8.4.27-1~deb13u1] (8.4.29-1~deb13u1 Debian-Security:13/stable-security [arm64]) []\nInst libx:i386 (1.0 Debian:13.8/stable [i386]) [php8.4-common:arm64 ]\nConf php-curl (2:8.4+96 Debian:13.8/stable [all])\n";
        let new = |name: &str, from: Option<&str>, to: &str| Unpacked {
            name: name.to_owned(),
            from: from.map(str::to_owned),
            to: to.to_owned(),
        };
        assert_eq!(
            plan(text).unwrap(),
            Plan {
                unpacked: vec![
                    new("libcurl4t64", None, "8.14.1-2+deb13u7"),
                    new(
                        "php8.4-common",
                        Some("8.4.27-1~deb13u1"),
                        "8.4.29-1~deb13u1"
                    ),
                    new("libx", None, "1.0"),
                ],
                removed: vec!["shop-app".to_owned(), "old".to_owned()],
            }
        );
        for unknown in [
            "Inst php-curl",
            "Inst php-curl [1",
            "Inst php-curl ()",
            "Remv ",
        ] {
            assert!(plan(unknown).is_err(), "{unknown}");
        }
    }

    #[test]
    fn sizes_are_read_with_their_unit_and_a_size_that_is_not_understood_is_an_error() {
        let read = |text: &str| sizes(text).map(|sizes| (sizes.download, sizes.unpacked));
        assert_eq!(
            read(
                "Need to get 15.4 MB of archives.\nAfter this operation, 50.8 MB of additional disk space will be used.\n"
            ),
            Ok((15_400_000, 50_800_000))
        );
        assert_eq!(
            read(
                "Need to get 0 B/91.2 kB of archives.\nAfter this operation, 1,399 kB of additional disk space will be used.\n"
            ),
            Ok((0, 1_399_000))
        );
        assert_eq!(
            read("After this operation, 440 kB disk space will be freed.\n"),
            Ok((0, 0))
        );
        assert_eq!(
            read("php-curl is already the newest version.\n"),
            Ok((0, 0))
        );
        for odd in [
            "Need to get many of archives.",
            "After this operation, 5 XB of additional disk space will be used.",
            "After this operation, something else.",
        ] {
            assert!(sizes(odd).is_err(), "{odd}");
        }
    }

    #[test]
    fn the_holder_of_the_lock_is_read_from_both_tools_and_only_from_a_failure() {
        let apt = "E: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process 8245 (unattended-upgr)\nE: Unable to acquire the dpkg frontend lock (/var/lib/dpkg/lock-frontend), is another process using it?\n";
        let holder_of = |stderr: &str| locked(&failed(stderr, ""));
        assert_eq!(
            holder_of(apt).unwrap().to_string(),
            "unattended-upgr, process 8245"
        );
        assert_eq!(
            holder_of(
                "dpkg: error: dpkg frontend lock was locked by <unknown> process with pid 77\nNote: removing the lock file is always wrong\n"
            ),
            Some(Holder {
                pid: Some(77),
                name: None
            })
        );
        assert_eq!(
            holder_of(
                "E: Unable to acquire the dpkg frontend lock (/x), is another process using it?\n"
            ),
            Some(Holder {
                pid: None,
                name: None
            })
        );
        assert_eq!(holder_of("E: Unable to locate package php-nosuch\n"), None);
        let mut passed = failed("", apt);
        passed.status = ExitStatus::from_raw(0);
        assert_eq!(locked(&passed), None);
        assert_eq!(
            holder(
                "Waiting for cache lock: Could not get lock /var/lib/dpkg/lock-frontend. It is held by process 9 (apt-get)..."
            ),
            Some(Holder {
                pid: Some(9),
                name: Some("apt-get".to_owned())
            })
        );
    }

    #[test]
    fn a_download_that_failed_is_told_from_a_full_disk_and_from_the_words_of_a_package() {
        for (stderr, expected) in [
            (
                "E: Failed to fetch http://deb.example.org/podman.deb  Could not connect to deb.example.org:80\nE: Unable to fetch some archives, maybe run apt-get update or try with --fix-missing?\n",
                true,
            ),
            (
                "W: Failed to fetch http://deb.example.org/InRelease  Temporary failure resolving 'deb.example.org'\nW: Some index files failed to download. They have been ignored, or old ones used instead.\n",
                true,
            ),
            (
                "E: Failed to fetch http://deb.example.org/podman.deb  Error writing to file - write (28: No space left on device)\n",
                false,
            ),
            ("shop: Failed to fetch the settings\n", false),
            ("E: Unable to locate package podman\n", false),
        ] {
            assert_eq!(not_fetched(&failed(stderr, "")), expected, "{stderr}");
        }
    }

    #[test]
    fn a_failure_is_explained_by_the_errors_and_the_packages_that_caused_them() {
        let output = failed(
            "E: Sub-process /usr/bin/dpkg returned an error code (1)\n",
            "Setting up bad-app (1) ...\nErrors were encountered while processing:\n bad-app\nProcessing triggers\n",
        );
        assert_eq!(
            reason(&output),
            "E: Sub-process /usr/bin/dpkg returned an error code (1)\nErrors were encountered while processing:\nbad-app"
        );
        assert_eq!(reason(&failed("one\n\ntwo\n", "")), "one\ntwo");
        assert_eq!(reason(&failed("", "")), "exit status: 100");
    }

    #[test]
    fn only_a_real_install_forbids_a_removal_and_a_removal_keeps_the_settings() {
        let mut request = Request {
            packages: vec!["php-gd".to_owned()],
            anew: false,
        };
        let simulated = change(Action::Install, &[SIMULATE], &request);
        assert_eq!(simulated[0], "install");
        assert_eq!(simulated.last().unwrap(), "php-gd");
        assert!(simulated.contains(&"--no-install-recommends".to_owned()));
        assert!(!simulated.contains(&"--no-remove".to_owned()));
        let install = real(Action::Install, &request);
        assert!(install.contains(&"--no-remove".to_owned()));
        assert!(!install.contains(&REINSTALL.to_owned()));
        let remove = real(Action::Remove, &request);
        assert_eq!(remove[0], "remove");
        assert!(remove.contains(&"APT::Get::Purge=false".to_owned()));
        assert!(
            !remove
                .iter()
                .any(|arg| arg == "--no-remove" || arg == "--purge")
        );
        request.anew = true;
        for argv in [
            change(Action::Install, &[SIMULATE], &request),
            real(Action::Install, &request),
        ] {
            assert!(argv.ends_with(&[REINSTALL.to_owned(), "php-gd".to_owned()]));
        }
    }
}
