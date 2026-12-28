mod check;
mod console;
mod enroll;
mod identity;
pub(crate) mod link;
mod status;
mod tool;

use std::process::ExitCode;

use clap::Subcommand;
use keel_sdk::AgentCommand;
use nix::unistd::{Uid, geteuid};

pub(crate) use self::check::{CheckArgs, Host};
use self::console::{Console, Site, Tty, plain};
pub(crate) use self::tool::{ToolError, Tools};
use crate::cli::{AgentAction, AgentArgs};
use crate::error::{Error, describe};
use crate::privileged::Catalogue;
use crate::runtime::Runtime;

pub use keel_host_agent::{Policy, PolicyError, journal};

pub const POLICY: &str = crate::privileged::DEFAULT_POLICY;
pub(crate) const NAME: &str = "agent";
const HELP: &str = "help";
const STATUS: &str = "status";
const USAGE: u8 = 2;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum CommandError {
    #[error(
        "{name:?}, a command of the product {product} for keel agent, is not a name of a command: a lowercase letter, then lowercase letters, digits or -"
    )]
    Name { product: String, name: String },
    #[error(
        "the command {name} of the product {product} takes the name of a command of keel agent itself"
    )]
    Own { product: String, name: String },
    #[error(
        "the command {name} of keel agent is contributed twice: by the product {first} and by the product {second}"
    )]
    Twice {
        name: String,
        first: String,
        second: String,
    },
}

#[derive(Debug)]
pub(crate) struct Commands(Vec<AgentCommand>);

impl Commands {
    pub(crate) fn of(contributed: Vec<AgentCommand>) -> Result<Self, CommandError> {
        let own = AgentAction::augment_subcommands(clap::Command::new(NAME));
        let own = |name: &str| name == HELP || own.find_subcommand(name).is_some();
        let mut commands: Vec<AgentCommand> = Vec::with_capacity(contributed.len());
        for command in contributed {
            let name = command.name().to_owned();
            let product = command.product().to_owned();
            if !named(&name) {
                return Err(CommandError::Name { product, name });
            }
            if own(&name) && name != STATUS {
                return Err(CommandError::Own { product, name });
            }
            let twice = commands.iter().find(|other| {
                other.name() == name && (name != STATUS || other.product() == product)
            });
            if let Some(other) = twice {
                return Err(CommandError::Twice {
                    name,
                    first: other.product().to_owned(),
                    second: product,
                });
            }
            commands.push(command);
        }
        commands.sort_by(|a, b| (a.name(), a.product()).cmp(&(b.name(), b.product())));
        Ok(Self(commands))
    }

    fn blocks(&self) -> impl Iterator<Item = &AgentCommand> {
        self.0.iter().filter(|command| command.name() == STATUS)
    }

    fn callable(&self) -> impl Iterator<Item = &AgentCommand> {
        self.0.iter().filter(|command| command.name() != STATUS)
    }

    fn help(&self) -> Option<String> {
        let width = self.callable().map(|command| command.name().len()).max()?;
        let lines: Vec<String> = self
            .callable()
            .map(|command| {
                format!(
                    "  {:width$}  {} ({})",
                    command.name(),
                    command.about(),
                    command.product()
                )
            })
            .collect();
        Some(format!("Commands of the products:\n{}", lines.join("\n")))
    }

    fn run(&self, site: &Site<'_>, words: &[String]) -> ExitCode {
        let name = words.first().map(String::as_str).unwrap_or_default();
        let Some(command) = self.callable().find(|command| command.name() == name) else {
            site.terminal.complain(&plain(&format!(
                "error: {name:?} is not a command of keel agent; keel agent --help lists them"
            )));
            return ExitCode::from(USAGE);
        };
        let console = Console::new(site, command.product());
        match command.run(&console, &words[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                site.terminal.complain(&plain(&format!("error: {error}")));
                ExitCode::FAILURE
            }
        }
    }
}

fn named(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn refusal(user: Uid) -> Option<String> {
    (!user.is_root()).then(|| {
        format!(
            "keel agent is the console of root on this host, and it runs as the uid {user}; run it as root"
        )
    })
}

fn perform(
    site: &Site<'_>,
    commands: &Commands,
    action: &AgentAction,
    catalogue: Catalogue,
) -> ExitCode {
    match action {
        AgentAction::Enroll(args) => enroll::run(site, args, catalogue),
        AgentAction::Status => status::run(site, commands),
        AgentAction::Check(_) => unreachable!("keel agent check opens no console"),
        AgentAction::Product(words) => commands.run(site, words),
    }
}

impl Runtime {
    pub(crate) fn agent_help(&self) -> Option<String> {
        let failed = |detail: String| Some(format!("The commands of the products: {detail}"));
        match self.host_catalogue() {
            Ok(catalogue) => match Commands::of(catalogue.commands) {
                Ok(commands) => commands.help(),
                Err(error) => failed(describe(&error)),
            },
            Err(error) => failed(describe(&error)),
        }
    }

    pub(crate) fn agent(&self, args: AgentArgs) -> Result<ExitCode, Error> {
        if let AgentAction::Check(check) = &args.action {
            return self.agent_check(args.opt, check);
        }
        let user = geteuid();
        if let Some(refusal) = refusal(user) {
            eprintln!("error: {refusal}");
            return Ok(ExitCode::FAILURE);
        }
        let mut catalogue = self.host_catalogue()?;
        let commands = match Commands::of(std::mem::take(&mut catalogue.commands)) {
            Ok(commands) => commands,
            Err(error) => {
                eprintln!("error: {}", describe(&error));
                return Ok(ExitCode::FAILURE);
            }
        };
        let site =
            Site::new(args.socket, args.opt, user.as_raw(), &Tty).map_err(Error::Executor)?;
        Ok(perform(&site, &commands, &args.action, catalogue))
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use clap::FromArgMatches;
    use keel_sdk::prelude::*;

    use super::console::testing::Transcript;
    use super::*;
    use crate::cli::{Cli, Command};

    fn command(product: &str, name: &str) -> AgentCommand {
        AgentCommand::new(product, name, "Say it", |console, args| {
            console.say(&args.join("|"));
            match args.first().map(String::as_str) {
                Some("fail") => Err(AgentOpError::new("vm.error.kept", "it is\u{1b} kept")),
                _ => Ok(()),
            }
        })
    }

    fn init(r: &mut Registrar) -> Result<()> {
        r.contribute(command("probe", "start-local"))
            .contribute(command("probe", "status"));
        Ok(())
    }

    static MODULE: ModuleDef = ModuleDef {
        id: "probe",
        version: "0.1.0",
        sdk: keel_sdk::VERSION,
        requires: &[],
        migrations: None,
        init,
    };

    static PROBE: ProductManifest = ProductManifest {
        id: "probe",
        name: "product.probe.brand",
        version: "0.1.0",
        api: 1,
        brand: Brand {
            logo: "product.probe.logo",
            hue: 30,
            chroma: 0.1,
        },
        modules: &[&MODULE],
        companion: false,
        bridges: &[],
        menu: &[],
        levels: LevelLabels {
            labels: &[],
            disabled: &[],
        },
        account_kinds: &["user"],
        i18n: &[("en", r#"{ "product": { "probe": { "brand": "Probe" } } }"#)],
        assets: &[],
        setup: None,
    };

    fn parse(runtime: &Runtime, line: &str) -> std::result::Result<Cli, clap::Error> {
        let words: Vec<OsString> = line.split(' ').map(OsString::from).collect();
        let matches = runtime.matched(&mut runtime.known().unwrap(), &words)?;
        Cli::from_arg_matches(&matches)
    }

    #[test]
    fn the_help_lists_the_commands_of_the_agent_and_of_the_products() {
        let runtime = Runtime::new().product(&PROBE);
        for line in ["keel agent --help", "keel help agent", "keel agent"] {
            let help = parse(&runtime, line).unwrap_err().to_string();
            for expected in [
                "  status  ",
                "\nCommands of the products:\n  start-local  Say it (probe)\n",
            ] {
                assert!(help.contains(expected), "{line}: {expected:?} in\n{help}");
            }
        }
        let help = parse(&Runtime::new(), "keel agent --help")
            .unwrap_err()
            .to_string();
        assert!(!help.contains("products:"), "{help}");
    }

    #[test]
    fn a_command_of_a_product_takes_every_word_after_its_name() {
        let runtime = Runtime::new().product(&PROBE);
        let parsed = |line: &str| match parse(&runtime, line).unwrap().command {
            Command::Agent(args) => args,
            other => panic!("{other:?}"),
        };
        let commands = Commands::of(runtime.host_catalogue().unwrap().commands).unwrap();
        let terminal = Transcript::default();
        let site = Site::new(PathBuf::new(), PathBuf::new(), 0, &terminal).unwrap();
        let run = |line: &str| {
            let action = parsed(line).action;
            perform(&site, &commands, &action, Catalogue::default())
        };
        assert_eq!(
            run("keel agent start-local web --force --socket x --help"),
            ExitCode::SUCCESS
        );
        assert_eq!(run("keel agent start-local fail"), ExitCode::FAILURE);
        assert_eq!(run("keel agent start"), ExitCode::from(USAGE));
        assert_eq!(
            *terminal.said.borrow(),
            ["web|--force|--socket|x|--help", "fail"]
        );
        assert_eq!(
            *terminal.complaints.borrow(),
            [
                "error: vm.error.kept: it is\\u{1b} kept",
                "error: \"start\" is not a command of keel agent; keel agent --help lists them"
            ]
        );
        for line in [
            "keel agent --socket /tmp/a.sock --opt /tmp/opt status",
            "keel agent status --socket /tmp/a.sock --opt /tmp/opt",
        ] {
            let args = parsed(line);
            assert!(matches!(args.action, AgentAction::Status), "{line}");
            assert_eq!(args.socket, PathBuf::from("/tmp/a.sock"));
            assert_eq!(args.opt, PathBuf::from("/tmp/opt"));
        }
    }

    #[test]
    fn a_command_has_a_name_of_its_own_among_the_products_and_the_status_a_block_for_each() {
        let of = |names: &[(&str, &str)]| {
            Commands::of(
                names
                    .iter()
                    .map(|(product, name)| command(product, name))
                    .collect(),
            )
            .map(|commands| commands.0.len())
        };
        let twice = |name: &str, first: &str, second: &str| {
            Err(CommandError::Twice {
                name: name.to_owned(),
                first: first.to_owned(),
                second: second.to_owned(),
            })
        };
        assert_eq!(of(&[("vm", "trash"), ("dns", "trash-2")]), Ok(2));
        assert_eq!(of(&[("vm", "status"), ("dns", "status")]), Ok(2));
        assert_eq!(
            of(&[("vm", "trash"), ("dns", "trash")]),
            twice("trash", "vm", "dns")
        );
        assert_eq!(
            of(&[("vm", "status"), ("vm", "status")]),
            twice("status", "vm", "vm")
        );
        assert!(matches!(
            of(&[("vm", "help")]),
            Err(CommandError::Own { .. })
        ));
        assert!(matches!(
            of(&[("vm", "enroll")]),
            Err(CommandError::Own { .. })
        ));
        for name in ["", "-x", "2fa", "Start", "start local", "../x"] {
            assert!(
                matches!(of(&[("vm", name)]), Err(CommandError::Name { .. })),
                "{name:?}"
            );
        }
    }

    #[test]
    fn the_console_belongs_to_root() {
        assert_eq!(refusal(Uid::from_raw(0)), None);
        assert!(refusal(Uid::from_raw(990)).unwrap().contains("as root"));
        let runtime = Runtime::new().product(&PROBE);
        let Command::Agent(args) = parse(&runtime, "keel agent start-local").unwrap().command
        else {
            panic!("keel agent is parsed as another command");
        };
        let expected = if geteuid().is_root() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
        assert_eq!(runtime.agent(args).unwrap(), expected);
    }
}
