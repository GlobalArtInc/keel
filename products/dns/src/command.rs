use std::ffi::OsString;

use clap::{Parser, Subcommand};
use keel::setup::{self, Asked};
use keel::{Command, ExitCode};

const NAME: &str = "keel dns";

pub static COMMAND: Command = Command {
    name: "dns",
    about: "Prepare this server to serve DNS zones",
    run,
};

#[derive(Debug, Parser)]
#[command(
    name = NAME,
    bin_name = NAME,
    about = "Prepare this server to serve DNS zones"
)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    #[command(
        about = "Install BIND when it is missing, include the zones of keel into its configuration and start it when this run installed it"
    )]
    Setup(Asked),
}

fn run(args: &[OsString]) -> ExitCode {
    let whole = std::iter::once(OsString::from(NAME)).chain(args.iter().cloned());
    match Cli::try_parse_from(whole) {
        Ok(Cli {
            action: Action::Setup(asked),
        }) => setup::perform(asked, crate::setup::steps),
        Err(error) => {
            let _ = error.print();
            ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2))
        }
    }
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
        assert_eq!(code(&["setup", "--help"]), ExitCode::SUCCESS);
        assert_eq!(code(&["setup", "--json"]), ExitCode::from(2));
        assert_eq!(code(&["setup", "named"]), ExitCode::from(2));
        assert_eq!(code(&[]), ExitCode::from(2));
    }
}
