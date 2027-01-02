use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use keel_host_agent::Node;
use keel_sdk::AgentCheck;
use nix::sys::statvfs::statvfs;
use tokio::process::Command;
use tokio::time::timeout;

use super::{Findings, Host, cut};

const SYSTEM: &str = "system";
const ARCH: &str = "arch";
const CONTAINER: &str = "container";
const SYSTEMD: &str = "systemd";
const CLOCK: &str = "clock";
const UNITS: &str = "units";
const SPACE: &str = "space";
const JOBS: &str = "jobs";

const SUPPORTED: &str = "Debian 13";
const SUPPORTED_ID: (&str, &str) = ("debian", "13");
const RELEASED_FOR: &str = "x86_64";
const CONTAINER_MARKS: [&str; 3] = [
    "/run/systemd/container",
    "/run/.containerenv",
    "/.dockerenv",
];
const CONTAINER_WORDS: [&str; 6] = [
    "docker",
    "lxc",
    "containerd",
    "kubepods",
    "podman",
    "libpod",
];
const PRIVILEGED_UNIT: &str = "keel-privileged.service";
const LINK_UNIT: &str = "keel-link.service";
const PLACES: [&str; 3] = ["/", "/var/lib", "/opt"];
const SPACE_WARN: u64 = 1024 * 1024 * 1024;
const SPACE_FAIL: u64 = 100 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;
const COMMAND_LIMIT: Duration = Duration::from_secs(5);

pub(super) fn system(host: &Host) -> AgentCheck {
    let path = host.at("/etc/os-release");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            return AgentCheck::fail(
                SYSTEM,
                format!(
                    "the system is not known, a node runs {SUPPORTED}: {}: {error}",
                    path.display()
                ),
            )
            .param("supported", SUPPORTED);
        }
    };
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .map(|value| value.trim().trim_matches(['"', '\'']))
            .unwrap_or_default()
    };
    let name = match field("PRETTY_NAME") {
        "" => "an unnamed system",
        name => name,
    };
    let check = if (field("ID"), field("VERSION_ID")) == SUPPORTED_ID {
        AgentCheck::ok(SYSTEM, name)
    } else {
        AgentCheck::fail(
            SYSTEM,
            format!("{name} is not supported, a node runs {SUPPORTED}"),
        )
    };
    check.param("system", name).param("supported", SUPPORTED)
}

pub(super) fn arch(host: &Host, node: Option<&Node>) -> AgentCheck {
    let arch = host.arch;
    let rehearsal = node.is_some_and(|node| node.release_key.is_some());
    let check = if arch == RELEASED_FOR {
        AgentCheck::ok(ARCH, arch)
    } else if rehearsal {
        AgentCheck::warn(
            ARCH,
            format!("{arch} gets its versions from the rehearsal channel of node.yaml alone"),
        )
    } else {
        AgentCheck::fail(
            ARCH,
            format!("Keel is released for {RELEASED_FOR}, and this server is {arch}"),
        )
    };
    check.param("arch", arch).param("supported", RELEASED_FOR)
}

pub(super) fn container(host: &Host) -> AgentCheck {
    let refused = |mark: &str| {
        AgentCheck::fail(
            CONTAINER,
            format!(
                "this is a container by {mark}, and a node is a server or a virtual machine of its own"
            ),
        )
    };
    if let Some(mark) = CONTAINER_MARKS
        .iter()
        .find(|mark| fs::symlink_metadata(host.at(mark)).is_ok())
    {
        return refused(mark);
    }
    let groups = "/proc/1/cgroup";
    match fs::read_to_string(host.at(groups)) {
        Ok(text) if CONTAINER_WORDS.iter().any(|word| text.contains(word)) => refused(groups),
        Ok(_) => AgentCheck::ok(CONTAINER, "not a container"),
        Err(error) => AgentCheck::warn(
            CONTAINER,
            format!("whether this is a container is not known: {groups}: {error}"),
        ),
    }
}

pub(super) fn systemd(host: &Host) -> AgentCheck {
    let booted = "/run/systemd/system";
    if host.at(booted).is_dir() {
        AgentCheck::ok(SYSTEMD, "systemd runs this server")
    } else {
        AgentCheck::fail(
            SYSTEMD,
            format!("systemd does not run this server: {booted} is not there"),
        )
    }
}

pub(super) async fn clock(host: &Host) -> AgentCheck {
    let args = ["show", "--property=NTPSynchronized", "--value"];
    match told(&host.timedatectl, &args, COMMAND_LIMIT).await {
        Ok((true, answer)) if answer == "yes" => AgentCheck::ok(CLOCK, "the clock is synchronized"),
        Ok((true, answer)) if answer == "no" => {
            AgentCheck::warn(CLOCK, "the clock is not synchronized with a time server")
        }
        Ok(_) => AgentCheck::warn(
            CLOCK,
            format!(
                "{} did not say whether the clock is synchronized",
                host.timedatectl.display()
            ),
        ),
        Err(reason) => AgentCheck::warn(
            CLOCK,
            format!("whether the clock is synchronized is not known: {reason}"),
        ),
    }
}

pub(super) async fn units(host: &Host, node: Option<&Node>) -> AgentCheck {
    let is_enrolled = node.is_some_and(|node| node.node.is_some());
    let expected: &[&str] = if is_enrolled {
        &[PRIVILEGED_UNIT, LINK_UNIT]
    } else {
        &[PRIVILEGED_UNIT]
    };
    let mut findings = Findings::new(UNITS);
    let mut is_heard = true;
    for unit in expected {
        let path = host.unit_dir.join(unit);
        if let Err(error) = fs::metadata(&path) {
            findings.fail(format!("{}: {error}", path.display()));
        } else if is_heard {
            is_heard = works(host, unit, &mut findings).await;
        }
    }
    let shown: Vec<String> = expected
        .iter()
        .map(|unit| format!("{unit} is enabled and active"))
        .collect();
    findings.finish(shown.join(", "))
}

async fn works(host: &Host, unit: &str, findings: &mut Findings) -> bool {
    for (verb, expected) in [("is-enabled", "enabled"), ("is-active", "active")] {
        match told(&host.systemctl, &[verb, unit], COMMAND_LIMIT).await {
            Ok((true, _)) => {}
            Ok((false, state)) if state.is_empty() => {
                findings.fail(format!("{unit} is not {expected}"));
            }
            Ok((false, state)) => findings.fail(format!("{unit} is {state}")),
            Err(reason) => {
                findings.warn(format!("systemd could not be asked: {reason}"));
                return false;
            }
        }
    }
    true
}

pub(super) fn space(host: &Host) -> AgentCheck {
    let measured: Vec<(&str, Result<u64, String>)> = PLACES
        .into_iter()
        .map(|place| (place, host.at(place)))
        .filter(|(_, path)| path.exists())
        .map(|(place, path)| (place, free_under(&path)))
        .collect();
    room(&measured)
}

fn room(measured: &[(&str, Result<u64, String>)]) -> AgentCheck {
    let mut findings = Findings::new(SPACE);
    let mut free = Vec::new();
    for (place, answer) in measured {
        match answer {
            Ok(bytes) => {
                let told = format!("{} MiB free under {place}", bytes / MIB);
                if *bytes < SPACE_FAIL {
                    findings.fail(format!("only {told}"));
                } else if *bytes < SPACE_WARN {
                    findings.warn(format!("{told}, below 1024"));
                }
                free.push(told);
            }
            Err(reason) => findings.fail(format!(
                "the free space under {place} is not known: {reason}"
            )),
        }
    }
    findings.finish(free.join(", "))
}

fn free_under(path: &Path) -> Result<u64, String> {
    let stat = statvfs(path).map_err(|error| error.to_string())?;
    Ok(widen(stat.blocks_available()).saturating_mul(widen(stat.fragment_size())))
}

fn widen(value: impl Into<u64>) -> u64 {
    value.into()
}

pub(super) async fn jobs(host: &Host) -> AgentCheck {
    let records = host.state.join("jobs");
    let open = match unfinished(&records) {
        Ok(open) => open,
        Err(error) => {
            return AgentCheck::fail(JOBS, format!("{}: {error}", records.display()));
        }
    };
    if open.is_empty() {
        return AgentCheck::ok(JOBS, "no job of a product is unfinished");
    }
    let args = [
        "list-units",
        "--all",
        "--plain",
        "--full",
        "--no-legend",
        "--no-pager",
        "keel-job-*.service",
    ];
    let listed = match told(&host.systemctl, &args, COMMAND_LIMIT).await {
        Ok((true, listed)) => listed,
        Ok((false, answer)) => {
            return AgentCheck::warn(JOBS, format!("systemd did not name the jobs: {answer}"));
        }
        Err(reason) => {
            return AgentCheck::warn(JOBS, format!("systemd did not name the jobs: {reason}"));
        }
    };
    let units: BTreeSet<&str> = listed
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    let lost: Vec<String> = open
        .iter()
        .filter(|(product, id)| {
            !units.contains(format!("keel-job-{product}-{id}.service").as_str())
                && !ended(&records.join(product).join(id))
        })
        .map(|(product, id)| format!("{product}/{id}"))
        .collect();
    if lost.is_empty() {
        return AgentCheck::ok(
            JOBS,
            format!("every unfinished job runs, {} in all", open.len()),
        );
    }
    AgentCheck::warn(
        JOBS,
        format!(
            "lost, neither the service nor the end of the job is there: {}",
            cut(&lost.join(", "))
        ),
    )
}

fn unfinished(records: &Path) -> io::Result<Vec<(String, String)>> {
    let mut open = Vec::new();
    for product in directories(records)? {
        let kept = records.join(&product);
        for id in directories(&kept)? {
            let record = kept.join(&id);
            if record.join("job.json").exists() && !ended(&record) {
                open.push((product.clone(), id));
            }
        }
    }
    Ok(open)
}

fn ended(record: &Path) -> bool {
    record.join("ended").exists()
}

fn directories(dir: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    names.sort();
    Ok(names)
}

pub(super) async fn told(
    program: &Path,
    args: &[&str],
    limit: Duration,
) -> Result<(bool, String), String> {
    let output = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    match timeout(limit, output).await {
        Ok(Ok(output)) => Ok((
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        )),
        Ok(Err(error)) => Err(format!("{}: {error}", program.display())),
        Err(_) => Err(format!(
            "{} did not answer within {limit:?}",
            program.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use keel_sdk::CheckStatus::{Fail, Ok as Fine, Warn};

    use super::super::testing::{NODE, Site, script};
    use super::*;

    #[test]
    fn a_node_is_a_debian_13_of_a_released_architecture_outside_of_a_container_under_systemd() {
        let site = Site::new();
        let host = &site.host;
        assert_eq!(system(host).status, Fine);
        assert_eq!(arch(host, None).status, Fine);
        assert_eq!(container(host).status, Fine);
        assert_eq!(systemd(host).status, Fine);

        for (release, name) in [
            (
                "PRETTY_NAME=\"Debian GNU/Linux 12 (bookworm)\"\nID=debian\nVERSION_ID=\"12\"\n",
                "Debian GNU/Linux 12 (bookworm)",
            ),
            (
                "ID_LIKE=debian\nID=ubuntu\nVERSION_ID=\"13\"\nPRETTY_NAME='Ubuntu 13'\n",
                "Ubuntu 13",
            ),
        ] {
            site.write("etc/os-release", release);
            let other = system(host);
            assert_eq!(other.status, Fail);
            assert_eq!(
                other.detail,
                format!("{name} is not supported, a node runs Debian 13")
            );
            assert_eq!(other.params["system"], name);
        }

        fs::remove_dir(host.at("/run/systemd/system")).unwrap();
        assert_eq!(systemd(host).status, Fail);

        site.write("proc/1/cgroup", "0::/system.slice/docker-1.scope\n");
        assert_eq!(container(host).status, Fail);
        fs::remove_file(host.at("/proc/1/cgroup")).unwrap();
        assert_eq!(container(host).status, Warn);
        site.write("run/systemd/container", "lxc");
        let inside = container(host);
        assert_eq!(inside.status, Fail);
        assert!(inside.detail.contains("/run/systemd/container"));
    }

    #[test]
    fn another_architecture_does_for_a_node_of_the_rehearsal_channel_alone() {
        let site = Site::new();
        let host = Host {
            arch: "aarch64",
            ..site.host.clone()
        };
        assert_eq!(arch(&host, None).status, Fail);
        let node = |key: &str| {
            site.write(
                "etc/keel/node.yaml",
                &format!("version: 1\npanel: panel.example.net:1501\nca: c\nrelease_key: {key}\n"),
            );
            Node::load(&host.node).unwrap()
        };
        assert_eq!(arch(&host, node("null").as_ref()).status, Fail);
        let rehearsing = arch(&host, node("/etc/keel/rehearsal.pub").as_ref());
        assert_eq!(rehearsing.status, Warn);
        assert_eq!(rehearsing.params["arch"], "aarch64");
    }

    #[tokio::test]
    async fn the_clock_and_the_units_are_what_systemd_says() {
        let site = Site::new();
        let mut host = site.host.clone();
        assert_eq!(clock(&host).await.status, Fine);
        assert_eq!(units(&host, None).await.status, Fine);

        host.timedatectl = script(&site.root().join("late"), "echo no");
        assert_eq!(clock(&host).await.status, Warn);
        host.systemctl = script(&site.root().join("stopped"), "echo failed; exit 3");
        let stopped = units(&host, None).await;
        assert_eq!(stopped.status, Fail);
        assert!(stopped.detail.contains("is failed"), "{stopped:?}");

        host.timedatectl = site.root().join("absent");
        host.systemctl = site.root().join("absent");
        assert_eq!(clock(&host).await.status, Warn);
        assert_eq!(units(&host, None).await.status, Warn);
        fs::remove_file(host.unit_dir.join(PRIVILEGED_UNIT)).unwrap();
        assert_eq!(units(&host, None).await.status, Fail);
    }

    #[tokio::test]
    async fn the_link_has_to_work_on_an_enrolled_node_alone() {
        let site = Site::new();
        let mut host = site.host.clone();
        host.systemctl = script(
            &site.root().join("linkless"),
            "test \"$2\" != keel-link.service || { echo inactive; exit 3; }",
        );
        for (id, status) in [(None, Fine), (Some(NODE), Fail)] {
            site.node(id, "panel.example.net:1501", "c");
            let node = Node::load(&host.node).unwrap();
            let checked = units(&host, node.as_ref()).await;
            assert_eq!(checked.status, status, "{checked:?}");
        }
        assert_eq!(units(&host, None).await.status, Fine);

        let node = Node::load(&host.node).unwrap();
        host.systemctl = site.host.systemctl.clone();
        assert_eq!(units(&host, node.as_ref()).await.status, Fine);
        fs::remove_file(host.unit_dir.join(LINK_UNIT)).unwrap();
        let absent = units(&host, node.as_ref()).await;
        assert_eq!(absent.status, Fail);
        assert!(absent.detail.contains(LINK_UNIT), "{absent:?}");
    }

    #[test]
    fn the_space_is_measured_and_a_little_of_it_warns_before_it_fails() {
        let site = Site::new();
        let measured = space(&site.host);
        assert!(measured.detail.contains("free under /opt"), "{measured:?}");
        for (free, status) in [
            (SPACE_WARN, Fine),
            (SPACE_WARN - 1, Warn),
            (SPACE_FAIL, Warn),
            (SPACE_FAIL - 1, Fail),
        ] {
            let places = [("/", Ok(SPACE_WARN)), ("/opt", Ok(free))];
            assert_eq!(room(&places).status, status, "{free}");
        }
        assert_eq!(room(&[("/", Err("gone".to_owned()))]).status, Fail);
    }

    #[tokio::test]
    async fn a_job_without_an_end_and_without_a_service_is_lost() {
        let site = Site::new();
        let mut host = site.host.clone();
        assert_eq!(jobs(&host).await.status, Fine);
        site.write("state/jobs/finish.sh", "");
        site.write("state/jobs/vm/a/job.json", "{}");
        site.write("state/jobs/vm/b/job.json", "{}");
        site.write("state/jobs/vm/b/ended", "");
        host.systemctl = script(
            &site.root().join("listing"),
            "echo 'keel-job-vm-a.service loaded active running a job'",
        );
        let running = jobs(&host).await;
        assert_eq!(
            (running.status, running.detail.as_str()),
            (Fine, "every unfinished job runs, 1 in all")
        );
        host.systemctl = script(&site.root().join("empty"), "true");
        let lost = jobs(&host).await;
        assert_eq!(lost.status, Warn);
        assert!(lost.detail.ends_with("is there: vm/a"), "{lost:?}");
        host.state = site.root().join("etc/os-release");
        assert_eq!(jobs(&host).await.status, Fail);
    }
}
