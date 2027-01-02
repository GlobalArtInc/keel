use std::error::Error;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use keel::ExitCode;
use keel_webmail::{Cleaner, Config, clean_letter, run, start_log};
use tokio::runtime::Runtime;

const CLEAN_LETTER: &str = "clean-letter";
const ITSELF: &str = "/proc/self/exe";

#[derive(Debug, Args)]
pub struct Asked {
    #[arg(
        long,
        value_name = "FILE",
        default_value = "/etc/keel-webmail/config.yaml",
        help = "The configuration of the client"
    )]
    config: PathBuf,
    #[command(subcommand)]
    step: Option<Step>,
}

#[derive(Debug, Subcommand)]
enum Step {
    #[command(name = CLEAN_LETTER, hide = true)]
    CleanLetter,
}

pub fn perform(asked: &Asked) -> ExitCode {
    match asked.step {
        Some(Step::CleanLetter) => clean_letter(),
        None => match serve(&asked.config) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("keel panel webmail: {error}");
                ExitCode::FAILURE
            }
        },
    }
}

fn serve(config: &Path) -> Result<(), Box<dyn Error>> {
    let config = Config::load(config)?;
    start_log(&config.log);
    Runtime::new()?.block_on(run(config, cleaner()))?;
    Ok(())
}

fn cleaner() -> Cleaner {
    Cleaner {
        program: ITSELF.into(),
        args: vec!["panel".into(), "webmail".into(), CLEAN_LETTER.into()],
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::super::{Action, Cli, NAME};
    use super::*;

    #[test]
    fn the_client_brings_its_page() {
        assert!(keel_webmail::has_page());
    }

    #[test]
    fn the_cleaner_is_this_binary_asked_for_the_hidden_step() {
        let cleaner = cleaner();
        assert_eq!(cleaner.program, Path::new(ITSELF));
        let (product, rest) = cleaner.args.split_first().unwrap();
        assert_eq!(product, super::super::COMMAND.name);
        let line = std::iter::once(NAME.into()).chain(rest.iter().cloned());
        let Action::Webmail(asked) = Cli::try_parse_from(line).unwrap().action else {
            panic!("{rest:?}");
        };
        assert!(matches!(asked.step, Some(Step::CleanLetter)));
    }
}
