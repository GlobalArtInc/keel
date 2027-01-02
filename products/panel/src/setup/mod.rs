mod ftp;
mod mail;
#[cfg(feature = "access")]
mod ssh;
mod web;
#[cfg(feature = "webmail")]
mod webmail;

use std::ffi::OsString;

use clap::{Args, Parser, Subcommand};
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
    #[cfg(feature = "webmail")]
    #[command(about = "Serve the mailboxes of this server to browsers, on a unix socket")]
    Webmail(webmail::Asked),
}

#[derive(Debug, Subcommand)]
enum Part {
    #[command(
        about = "Install vsftpd when it is missing, point it at the FTP accounts of the panel and start it when this run installed it"
    )]
    Ftp(Asked),
    #[command(
        about = "Install postfix, dovecot and rspamd when they are missing, point them at the mailboxes of keel, sign the mail of the programs of this server unless it has a filter of its own, and start what this run installed"
    )]
    Mail(MailAsked),
    #[cfg(feature = "access")]
    #[command(
        about = "Make sshd let the accounts of the sites in by the keys of keel alone and leave everybody else as they are"
    )]
    Ssh(SshAsked),
    #[command(
        about = "Install nginx and PHP when they are missing, make the directories of the sites and start them when this run installed them"
    )]
    Web(Asked),
}

#[derive(Debug, Args)]
struct MailAsked {
    #[command(flatten)]
    asked: Asked,
    #[arg(
        long,
        conflicts_with_all = ["check", "json", "turn_on"],
        help = "Only answer the questions of the packages and keep the stock filter of rspamd from starting, for a program that installs them itself"
    )]
    before_packages: bool,
}

#[cfg(feature = "access")]
#[derive(Debug, Args)]
struct SshAsked {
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
        value_name = "ACCOUNTS",
        help = "Say which accounts of the sites keep the shell they have now: all, none or their names with a comma between"
    )]
    keep_shell: Option<ssh::Kept>,
}

fn run(args: &[OsString]) -> ExitCode {
    let whole = std::iter::once(OsString::from(NAME)).chain(args.iter().cloned());
    match Cli::try_parse_from(whole) {
        Ok(Cli {
            action: Action::Setup(part),
        }) => match part {
            Part::Ftp(asked) => setup::perform(asked, ftp::steps),
            Part::Web(asked) => setup::perform(asked, web::steps),
            Part::Mail(MailAsked {
                asked,
                before_packages,
            }) => match before_packages {
                true => setup::perform(asked, mail::before_packages),
                false => setup::perform(asked, mail::steps),
            },
            #[cfg(feature = "access")]
            Part::Ssh(SshAsked {
                check,
                json,
                keep_shell,
            }) => {
                let asked = Asked {
                    check,
                    json,
                    turn_on: false,
                };
                setup::perform(asked, |setup| ssh::steps(setup, keep_shell.as_ref()))
            }
        },
        #[cfg(feature = "webmail")]
        Ok(Cli {
            action: Action::Webmail(asked),
        }) => webmail::perform(&asked),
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
    fn the_help_of_the_mail_names_the_filter_the_installer_looks_for() {
        use clap::CommandFactory;

        let mut cli = Cli::command();
        let setup = cli.find_subcommand_mut("setup").unwrap();
        let mail = setup.find_subcommand_mut("mail").unwrap();
        assert!(mail.render_long_help().to_string().contains("rspamd"));
    }

    #[test]
    fn the_command_line_is_whole_and_refuses_what_it_does_not_know() {
        use clap::CommandFactory;

        Cli::command().debug_assert();
        let code = |args: &[&str]| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            run(&args)
        };
        for part in ["ftp", "mail", "web"] {
            assert_eq!(code(&["setup", part, "--help"]), ExitCode::SUCCESS);
            assert_eq!(code(&["setup", part, "--json"]), ExitCode::from(2));
        }
        for with in ["--check", "--turn-on"] {
            let both = code(&["setup", "mail", "--before-packages", with]);
            assert_eq!(both, ExitCode::from(2));
        }
        assert_eq!(
            code(&["setup", "ftp", "--before-packages"]),
            ExitCode::from(2)
        );
        let ssh = code(&["setup", "ssh", "--help"]);
        assert_eq!(ssh == ExitCode::SUCCESS, cfg!(feature = "access"));
        for wrong in ["--json", "--turn-on", "--keep-shell", "--keep-shell=a,"] {
            assert_eq!(code(&["setup", "ssh", wrong]), ExitCode::from(2));
        }
        let webmail = code(&["webmail", "--help"]);
        assert_eq!(webmail == ExitCode::SUCCESS, cfg!(feature = "webmail"));
        assert_eq!(code(&["webmail", "--config"]), ExitCode::from(2));
        assert_eq!(code(&["setup", "post"]), ExitCode::from(2));
        assert_eq!(code(&["setup"]), ExitCode::from(2));
    }
}
