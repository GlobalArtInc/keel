use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use keel::{Command, ExitCode, agent};

use crate::service;
use crate::setup::{Asked, Setup};

const NAME: &str = "keel containers";

pub static COMMAND: Command = Command {
    name: "containers",
    about: "Prepare this server for containers and keep them running",
    run,
};

#[derive(Debug, Parser)]
#[command(
    name = NAME,
    bin_name = NAME,
    about = "Prepare this server for containers and keep them running"
)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    #[command(
        about = "Keep the port rules and start the containers that have to run; systemd runs it"
    )]
    Service {
        #[arg(long, default_value = agent::POLICY, value_name = "PATH")]
        policy: PathBuf,
    },
    #[command(
        about = "Install the engine when there is none, write the section of agent.yaml and turn the services on"
    )]
    Setup(Asked),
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
    let ended = match cli.action {
        Action::Service { policy } => service::serve(&policy).map_err(|fault| fault.to_string()),
        Action::Setup(asked) => set_up(asked).map_err(|fault| fault.to_string()),
    };
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn set_up(asked: Asked) -> Result<(), crate::setup::Fault> {
    if !rustix::process::geteuid().is_root() {
        return Err(crate::setup::Fault::NotRoot);
    }
    if asked.json {
        let mut note = |line: &str| eprintln!("{line}");
        let answer = Setup::new("/".into(), asked, &mut ask, &mut note).answer()?;
        println!("{answer}");
        return Ok(());
    }
    Setup::new("/".into(), asked, &mut ask, &mut |line: &str| {
        println!("{line}")
    })
    .run()
}

fn ask(question: &str) -> io::Result<Option<String>> {
    if !io::stdin().is_terminal() {
        return Ok(None);
    }
    print!("{question} ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    Ok(Some(answer.trim().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_is_whole_and_refuses_what_it_does_not_know() {
        use clap::CommandFactory;

        Cli::command().debug_assert();
        let code = |args: &[&str]| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            run(&args)
        };
        assert_eq!(code(&["--help"]), ExitCode::SUCCESS);
        assert_eq!(code(&["setup", "--help"]), ExitCode::SUCCESS);
        assert_eq!(code(&["setup", "--shared-ids=yes"]), ExitCode::from(2));
        assert_eq!(code(&["setup", "--json"]), ExitCode::from(2));
        assert_eq!(code(&[]), ExitCode::from(2));
    }
}
