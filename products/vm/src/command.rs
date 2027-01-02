use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use keel::agent::{self, Policy as HostPolicy, journal};
use keel::sdk::serde_json::{Value, json};
use keel::setup::{Asked, Fault};
use keel::{Command, ExitCode};
use keel_vm_agent::Parts;
use keel_vm_agent::going_down::{self, Patience};
use keel_vm_agent::policy::{BridgePolicy, NodePolicy};

use crate::section::{BRIDGES, OWN, STORAGES};
use crate::setup::{Wanted, Work};

const NAME: &str = "keel vm";
const ABOUT: &str = "Prepare this server for machines";
const PATIENCE: Duration = Duration::from_secs(30);
const A_STORAGE: &str =
    "<name>=<directory> is expected, such as local-nvme=/var/lib/keel-vm/local-nvme";
const A_BRIDGE: &str = "<name>:untagged, <name>:<VLANs> or <name>:untagged:<VLANs> is expected, such as br0:untagged:120,200-299";

pub static COMMAND: Command = Command {
    name: "vm",
    about: ABOUT,
    run,
};

#[derive(Debug, Parser)]
#[command(name = NAME, bin_name = NAME, about = ABOUT)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    #[command(
        about = "Install libvirt and QEMU, prepare the storages, name them and the bridges in agent.yaml and say what is missing"
    )]
    Setup(Flags),
    #[command(
        about = "Ask the guests of the machines to shut down and wait for them, when the server itself goes down; keel-vm-guests.service runs it"
    )]
    Shutdown,
}

#[derive(Debug, Args)]
struct Flags {
    #[arg(long, help = "Show what would be changed and change nothing")]
    check: bool,
    #[arg(
        long,
        requires = "check",
        help = "Print what the check has found as one line of JSON"
    )]
    json: bool,
    #[arg(
        long,
        conflicts_with_all = ["storage", "bridge"],
        help = "Only add the source of packages libvirt and QEMU come from"
    )]
    source: bool,
    #[arg(
        long,
        value_name = "NAME=DIRECTORY",
        value_parser = storage,
        help = "The directory an XFS volume of its own is mounted at; may be repeated"
    )]
    storage: Vec<(String, PathBuf)>,
    #[arg(
        long,
        value_name = "NAME[:untagged][:VLANS]",
        value_parser = bridge,
        help = "A bridge machines join and the VLANs they may use on it, such as br0:untagged:120,200-299; may be repeated"
    )]
    bridge: Vec<(String, BridgePolicy)>,
}

fn run(args: &[OsString]) -> ExitCode {
    let whole = std::iter::once(OsString::from(NAME)).chain(args.iter().cloned());
    let action = match Cli::try_parse_from(whole) {
        Ok(cli) => cli.action,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2));
        }
    };
    let ended = match action {
        Action::Setup(flags) => done(flags),
        Action::Shutdown => shut_down(),
    };
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(fault) => {
            eprintln!("error: {fault}");
            ExitCode::FAILURE
        }
    }
}

fn done(flags: Flags) -> Result<(), Fault> {
    if !rustix::process::geteuid().is_root() {
        return Err(Fault::NotRoot);
    }
    let work = Work {
        base: Path::new("/"),
        parts: Parts::of_host(),
        patience: PATIENCE,
        wanted: Wanted {
            source: flags.source,
            storages: flags.storage,
            bridges: flags.bridge,
        },
    };
    if flags.json {
        let answer = work.answer(&mut |line| eprintln!("{line}"))?;
        println!("{answer}");
        return Ok(());
    }
    let asked = Asked {
        check: flags.check,
        ..Asked::default()
    };
    work.perform(asked, &mut |line| println!("{line}"))
}

fn shut_down() -> Result<(), Fault> {
    if !rustix::process::geteuid().is_root() {
        return Err(Fault::NotRoot);
    }
    if let Err(error) = journal::init() {
        eprintln!("warning: {error}");
    }
    let policy = policy_or_its_defaults(Path::new(agent::POLICY))?;
    let mut say = |line: &str| println!("{line}");
    going_down::shut_down(&Parts::of_host(), &policy, Patience::OF_A_SERVER, &mut say)
        .map_err(|error| Fault::refused("machines_left", error.detail()))
}

fn policy_or_its_defaults(path: &Path) -> Result<NodePolicy, Fault> {
    let nothing = json!({});
    let read = HostPolicy::load(path)
        .map_err(|error| error.to_string())
        .and_then(|host| {
            NodePolicy::read(host.class(OWN, OWN).unwrap_or(&nothing))
                .map_err(|error| error.detail().to_owned())
        });
    read.or_else(|reason| {
        eprintln!(
            "warning: {} is not read, the machines are looked for where they are by default: {reason}",
            path.display()
        );
        NodePolicy::read(&nothing).map_err(|error| Fault::refused("section", error.detail()))
    })
}

fn storage(text: &str) -> Result<(String, PathBuf), String> {
    let (name, path) = text.split_once('=').ok_or(A_STORAGE)?;
    let mut read = read(STORAGES, name, &json!(path))?;
    read.storages
        .pop_first()
        .ok_or_else(|| A_STORAGE.to_owned())
}

fn bridge(text: &str) -> Result<(String, BridgePolicy), String> {
    let mut parts = text.split(':');
    let name = parts.next().unwrap_or_default();
    let (untagged, vlans) = match parts.collect::<Vec<_>>()[..] {
        ["untagged"] => (true, Vec::new()),
        ["untagged", vlans] => (true, vlans.split(',').collect()),
        [vlans] => (false, vlans.split(',').collect()),
        _ => return Err(A_BRIDGE.to_owned()),
    };
    let asked = json!({ "untagged": untagged, "vlans": vlans });
    let mut read = read(BRIDGES, name, &asked)?;
    read.bridges.pop_first().ok_or_else(|| A_BRIDGE.to_owned())
}

fn read(map: &str, name: &str, value: &Value) -> Result<NodePolicy, String> {
    NodePolicy::read(&json!({ map: { name: value } })).map_err(|error| error.detail().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_storage_and_a_bridge_are_checked_before_anything_else_happens() {
        let (name, path) = storage("local-nvme=/var/lib/keel-vm/local-nvme/").unwrap();
        assert_eq!(name, "local-nvme");
        assert_eq!(path, Path::new("/var/lib/keel-vm/local-nvme"));
        for text in [
            "local",
            "=/srv/vm",
            "local=srv/vm",
            "local=/",
            "local=/srv/../etc",
            "Local=/srv/vm",
            "local\n=/srv/vm",
        ] {
            storage(text).unwrap_err();
        }
        for (text, untagged, vlans) in [
            ("br0:untagged", true, vec![]),
            ("br0:120,200-299", false, vec!["120", "200-299"]),
            ("br0:untagged:120", true, vec!["120"]),
        ] {
            let (name, bridge) = bridge(text).unwrap();
            assert_eq!(name, "br0");
            assert_eq!(bridge.untagged, untagged);
            let named: Vec<String> = bridge.vlans.iter().map(ToString::to_string).collect();
            assert_eq!(named, vlans);
        }
        for text in [
            "br0",
            "br0:",
            "br0:tagged",
            "br0:4095",
            "br0:untagged:120:130",
            ":untagged",
            "../br0:untagged",
        ] {
            bridge(text).unwrap_err();
        }
    }

    #[test]
    fn the_json_answer_needs_the_check_and_the_source_goes_alone() {
        let parsed = |args: &str| Cli::try_parse_from(args.split(' '));
        parsed("vm setup --check --json --storage a=/srv/a --storage b=/srv/b").unwrap();
        parsed("vm setup --source --check --json").unwrap();
        parsed("vm setup --json").unwrap_err();
        parsed("vm setup --source --bridge br0:untagged").unwrap_err();
    }

    #[test]
    fn a_policy_that_cannot_be_read_leaves_the_defaults() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("agent.yaml");
        let with = |section: &str| {
            format!("policy:\n  products:\n    vm: {{ classes: {{ vm: {section} }} }}\n")
        };
        let of = |text: &str| {
            std::fs::write(&path, text).unwrap();
            policy_or_its_defaults(&path).unwrap()
        };
        let defaults = policy_or_its_defaults(&path).unwrap();
        assert_eq!(defaults, NodePolicy::read(&json!({})).unwrap());
        assert_eq!(of("policy: ["), defaults);
        assert_eq!(of(&with("{ state: srv/vm }")), defaults);
        let state = of(&with("{ state: /srv/vm }")).state;
        assert_eq!(state, Path::new("/srv/vm"));
    }

    #[test]
    fn nobody_but_root_gets_as_far_as_a_check() {
        if !rustix::process::geteuid().is_root() {
            let cli = Cli::try_parse_from(["vm", "setup", "--check"]).unwrap();
            let Action::Setup(flags) = cli.action else {
                panic!("another command than the setup");
            };
            assert!(matches!(done(flags), Err(Fault::NotRoot)));
            assert!(matches!(shut_down(), Err(Fault::NotRoot)));
        }
    }
}
