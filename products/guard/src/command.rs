use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};

use clap::{Parser, Subcommand};
use keel::setup::{self, Asked};
use keel::{Command, ExitCode};
use keel_guard_agent::{Guard, Kept, Look, Machine, Refused, System};
use keel_guard_firewall::State;
use keel_guard_rules::foreign::{Conflict, Place};
use keel_guard_rules::loaded::Table;

const NAME: &str = "keel guard";
const TERMINAL: &str = "/dev/tty";
const OPEN: &str = "every port this server listens on is open";

pub static COMMAND: Command = Command {
    name: "guard",
    about: "Prepare this server for its firewall, look at it, keep a change or turn it off",
    run,
};

#[derive(Debug, Parser)]
#[command(
    name = NAME,
    bin_name = NAME,
    about = "Prepare this server for its firewall, look at it, keep a change or turn it off"
)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    #[command(
        about = "Install nftables when it is missing, write the section of agent.yaml and let the rules load when the server starts"
    )]
    Setup(Asked),
    #[command(
        about = "Say whether the firewall is on, what waits for a confirmation and what is wrong"
    )]
    Status,
    #[command(
        about = "Keep the change that waits, from an SSH connection opened after it or from the console"
    )]
    Keep,
    #[command(
        about = "Turn the firewall off without the panel, the agent and the database; the ports it closed are open again"
    )]
    Off,
}

#[derive(Debug, thiserror::Error)]
enum Fault {
    #[error("the firewall is changed by root alone; run it as root")]
    NotRoot,
    #[error("{0}")]
    Refused(#[from] Refused),
    #[error(
        "no new SSH connection has come through the new rules: open another one to this server, not over a shared connection, and run keel guard keep in it"
    )]
    NotEntered,
    #[error("another firewall is in the way: {0}")]
    Conflict(String),
    #[error("{0}; {1}")]
    NotOff(Refused, String),
    #[error("the firewall was turned off, but {0}")]
    StillThere(String),
}

fn run(args: &[OsString]) -> ExitCode {
    let whole = std::iter::once(OsString::from(NAME)).chain(args.iter().cloned());
    let cli = match Cli::try_parse_from(whole) {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2));
        }
    };
    let done = match cli.action {
        Action::Setup(asked) => return setup::perform(asked, crate::setup::steps),
        Action::Status => {
            with_guard(|guard, machine| Ok(told(&guard.look(None)?, &machine.table())))
        }
        Action::Keep => {
            with_guard(|guard, _| Ok(kept(guard.keep_from_seat(std::process::id(), agrees)?)))
        }
        Action::Off => with_guard(|guard, machine| turned_off(guard.off(), &machine.table())),
    };
    match done {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(fault) => {
            eprintln!("error: {fault}");
            ExitCode::FAILURE
        }
    }
}

fn with_guard(
    job: impl FnOnce(&Guard<Machine>, &Machine) -> Result<Vec<String>, Fault>,
) -> Result<Vec<String>, Fault> {
    if !rustix::process::geteuid().is_root() {
        return Err(Fault::NotRoot);
    }
    let guard = Guard::new(Machine::default(), BTreeSet::new());
    job(&guard, &Machine::default()).map_err(|fault| match fault {
        Fault::Refused(Refused::NotEntered) => Fault::NotEntered,
        Fault::Refused(Refused::Conflict(conflicts)) => {
            let named: Vec<String> = conflicts.iter().map(name_of).collect();
            Fault::Conflict(named.join(", "))
        }
        fault => fault,
    })
}

fn turned_off(
    off: Result<(), Refused>,
    table: &Result<Table, String>,
) -> Result<Vec<String>, Fault> {
    match (off, table) {
        (Ok(()), Ok(Table::Absent)) => Ok(vec![format!("the firewall is off: {OPEN}")]),
        (Ok(()), table) => Err(Fault::StillThere(ports(table))),
        (Err(refused), Ok(Table::Absent)) => Err(Fault::NotOff(
            refused,
            format!("{OPEN} now, but the saved rules may be loaded again"),
        )),
        (Err(refused), table) => Err(Fault::NotOff(refused, ports(table))),
    }
}

fn ports(table: &Result<Table, String>) -> String {
    match table {
        Ok(Table::Absent) => OPEN.to_owned(),
        Ok(Table::Torn | Table::Loaded { .. }) => {
            "a table of the firewall is in the kernel and may close ports".to_owned()
        }
        Err(error) => {
            format!("it is not known whether a table of the firewall is in the kernel: {error}")
        }
    }
}

fn name_of(conflict: &Conflict) -> String {
    let at = |place: &Place| {
        format!(
            "the chain {} of the table {} {}",
            place.chain, place.family, place.table
        )
    };
    match conflict {
        Conflict::Ufw => "ufw".to_owned(),
        Conflict::Firewalld => "firewalld".to_owned(),
        Conflict::OldTables => "rules of the older iptables".to_owned(),
        Conflict::Cluster(place) => format!("rules of a container cluster in {}", at(place)),
        Conflict::Drops(place) => format!("{} drops packets", at(place)),
        Conflict::Untracked(place) => {
            format!("{} takes packets out of connection tracking", at(place))
        }
        Conflict::Unknown(place) => format!("{} has a rule keel does not know", at(place)),
    }
}

fn agrees(console: &str) -> bool {
    let asked = asked(console);
    if let Err(error) = &asked {
        eprintln!("{TERMINAL}: {error}");
    }
    asked.is_ok_and(|answer| answer.trim() == "yes")
}

fn asked(console: &str) -> io::Result<String> {
    let mut terminal = OpenOptions::new().read(true).write(true).open(TERMINAL)?;
    write!(
        terminal,
        "{console} is the console of this server, so nothing proves that the panel and SSH are still reachable from outside. Keep the new rules? [yes/No] "
    )?;
    let mut answer = String::new();
    BufReader::new(terminal).read_line(&mut answer)?;
    Ok(answer)
}

fn kept(kept: Kept) -> Vec<String> {
    let mut lines = vec!["the change is kept".to_owned()];
    if !kept.is_loaded {
        lines.push(
            "the kernel did not take the rules yet; the agent loads them again within 15 seconds"
                .to_owned(),
        );
    }
    lines
}

fn told(look: &Look, table: &Result<Table, String>) -> Vec<String> {
    let mut lines = vec![match (State::of(look), &look.trial) {
        (State::Off, _) => format!("the firewall is off: {}", ports(table)),
        (State::NotLoaded, _) if look.is_on => format!(
            "the firewall is on, but the rules in force are not in the kernel: {}",
            ports(table)
        ),
        (State::NotLoaded, _) => {
            format!(
                "no rules of the firewall are in force, but {}",
                ports(table)
            )
        }
        (State::Trial, Some(trial)) => format!(
            "a change of the firewall waits {} more seconds; without {NAME} keep or a confirmation in the panel the former rules come back",
            trial.left
        ),
        (State::Trial | State::On, _) => "the firewall is on".to_owned(),
    }];
    if let Some(rules) = &look.rules {
        lines.push(format!("rules: {}", rules.as_slice().len()));
    }
    for conflict in &look.conflicts {
        lines.push(format!(
            "another firewall is on this server: {}",
            name_of(conflict)
        ));
    }
    lines.extend(
        look.problems
            .iter()
            .map(|problem| format!("problem: {problem}")),
    );
    lines
}

#[cfg(test)]
mod tests {
    use keel_guard_agent::{TrialLook, WayIn};
    use keel_guard_rules::table::VersionId;

    use super::*;

    fn look() -> Look {
        Look {
            release: None,
            is_proven: true,
            is_on: false,
            is_loaded: true,
            current: None,
            rules: None,
            trial: None,
            rolled_back: None,
            way: WayIn::Unknown,
            conflicts: BTreeSet::new(),
            listeners: Vec::new(),
            services: Vec::new(),
            ssh: BTreeSet::new(),
            is_ssh_installed: true,
            panel: BTreeSet::new(),
            nodes: BTreeSet::new(),
            is_ftp_silent: false,
            problems: Vec::new(),
        }
    }

    #[test]
    fn the_command_line_is_whole_and_refuses_what_it_does_not_know() {
        use clap::CommandFactory;

        Cli::command().debug_assert();
        let code = |args: &[&str]| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            run(&args)
        };
        for action in ["setup", "status", "keep", "off"] {
            assert_eq!(code(&[action, "--help"]), ExitCode::SUCCESS, "{action}");
            assert_eq!(code(&[action, "now"]), ExitCode::from(2), "{action}");
        }
        assert_eq!(code(&["keep", "--yes"]), ExitCode::from(2));
        assert_eq!(code(&["setup", "--json"]), ExitCode::from(2));
        assert_eq!(code(&[]), ExitCode::from(2));
        if !rustix::process::geteuid().is_root() {
            for action in ["status", "keep", "off"] {
                assert_eq!(code(&[action]), ExitCode::FAILURE, "{action}");
            }
        }
    }

    #[test]
    fn the_status_says_the_state_what_waits_and_what_is_wrong() {
        let absent = Ok(Table::Absent);
        let first = |look: &Look| told(look, &absent)[0].clone();
        assert_eq!(first(&look()), format!("the firewall is off: {OPEN}"));
        let mut on = look();
        on.is_on = true;
        assert_eq!(first(&on), "the firewall is on");
        on.conflicts = BTreeSet::from([
            Conflict::Ufw,
            Conflict::Drops(Place {
                family: "ip".to_owned(),
                table: "filter".to_owned(),
                chain: "INPUT".to_owned(),
            }),
        ]);
        on.problems = vec![Refused::Broken("torn".to_owned())];
        assert_eq!(
            told(&on, &absent)[1..],
            [
                "another firewall is on this server: ufw",
                "another firewall is on this server: the chain INPUT of the table ip filter drops packets",
                "problem: the saved rules cannot be read: torn"
            ]
        );
        on.is_loaded = false;
        assert!(first(&on).ends_with(OPEN));
        for table in [Ok(Table::Torn), Err("nft is gone".to_owned())] {
            for is_on in [true, false] {
                on.is_on = is_on;
                let line = told(&on, &table)[0].clone();
                assert!(line.ends_with(&ports(&table)), "{line}");
                assert!(!line.contains(OPEN), "{line}");
            }
        }
        on.trial = Some(TrialLook {
            id: VersionId::new("a").unwrap(),
            left: 90,
            rules: None,
            entered: false,
            ssh_seen: BTreeSet::new(),
        });
        assert!(first(&on).contains("90 more seconds"));
    }

    #[test]
    fn the_ports_are_said_to_be_open_only_when_the_table_is_gone() {
        let disk = || Err(Refused::Disk("read-only".to_owned()));
        let unknown = || Err("nft is gone".to_owned());
        assert_eq!(
            turned_off(Ok(()), &Ok(Table::Absent)).unwrap(),
            [format!("the firewall is off: {OPEN}")]
        );
        for (off, table, is_open) in [
            (disk(), Ok(Table::Absent), true),
            (disk(), Ok(Table::Torn), false),
            (Ok(()), Ok(Table::Torn), false),
            (Ok(()), unknown(), false),
            (disk(), unknown(), false),
        ] {
            let said = turned_off(off, &table).unwrap_err().to_string();
            assert_eq!(said.contains(OPEN), is_open, "{said}");
        }
    }
}
