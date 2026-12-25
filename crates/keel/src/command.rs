use std::ffi::OsString;
use std::process::ExitCode;

use clap::{Arg, ArgMatches, value_parser};

const ARGS: &str = "args";

#[derive(Clone, Copy, Debug)]
pub struct Command {
    pub name: &'static str,
    pub about: &'static str,
    pub run: fn(&[OsString]) -> ExitCode,
}

impl Command {
    pub(crate) fn clap(&self) -> clap::Command {
        clap::Command::new(self.name)
            .about(self.about)
            .disable_help_flag(true)
            .arg(
                Arg::new(ARGS)
                    .value_name("ARG")
                    .num_args(0..)
                    .trailing_var_arg(true)
                    .allow_hyphen_values(true)
                    .value_parser(value_parser!(OsString)),
            )
    }

    pub(crate) fn answer(&self, matches: &ArgMatches) -> Option<ExitCode> {
        let (name, given) = matches.subcommand()?;
        if name != self.name {
            return None;
        }
        let args: Vec<OsString> = given
            .get_many::<OsString>(ARGS)
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        Some((self.run)(&args))
    }
}
