mod ftp;
mod mail;

use std::ffi::OsString;

use clap::{Parser, Subcommand};
use keel::setup::{self, Asked};
use keel::{Command, ExitCode};

const NAME: &str = "keel panel";

pub static COMMAND: Command = Command {
    name: "panel",
    about: "Prepare this server for hosting",
    run,
};

#[derive(Debug, Parser)]
#[command(name = NAME, bin_name = NAME, about = "Prepare this server for hosting")]
struct Cli {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    #[command(subcommand, about = "Prepare the programs of one part of the panel")]
    Setup(Part),
}

#[derive(Debug, Subcommand)]
enum Part {
    #[command(
        about = "Install vsftpd when it is missing, point it at the FTP accounts of the panel and start it when this run installed it"
    )]
    Ftp(Asked),
    #[command(
        about = "Install postfix and dovecot when they are missing, point them at the mailboxes of keel and start them when this run installed them"
    )]
    Mail(Asked),
}

fn run(args: &[OsString]) -> ExitCode {
    let whole = std::iter::once(OsString::from(NAME)).chain(args.iter().cloned());
    match Cli::try_parse_from(whole) {
        Ok(Cli {
            action: Action::Setup(part),
        }) => match part {
            Part::Ftp(asked) => setup::perform(asked, ftp::steps),
            Part::Mail(asked) => setup::perform(asked, mail::steps),
        },
        Err(error) => {
            let _ = error.print();
            ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    pub(super) static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    #[test]
    fn the_command_line_is_whole_and_refuses_what_it_does_not_know() {
        use clap::CommandFactory;

        Cli::command().debug_assert();
        let code = |args: &[&str]| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            run(&args)
        };
        for part in ["ftp", "mail"] {
            assert_eq!(code(&["setup", part, "--help"]), ExitCode::SUCCESS);
            assert_eq!(code(&["setup", part, "--json"]), ExitCode::from(2));
        }
        assert_eq!(code(&["setup", "post"]), ExitCode::from(2));
        assert_eq!(code(&["setup"]), ExitCode::from(2));
    }
}
