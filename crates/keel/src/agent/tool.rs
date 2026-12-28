use std::process::ExitCode;

use keel_sdk::AgentTool;

use crate::cli::AgentToolArgs;
use crate::error::{Error, describe};
use crate::runtime::Runtime;

const NAME_LIMIT: usize = 63;
const EXIT_USAGE: u8 = 64;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ToolError {
    #[error(
        "{0:?} is not a name of a tool: a lowercase letter, then lowercase letters, digits, ., _ or -, at most {NAME_LIMIT} together"
    )]
    Name(String),
    #[error("the tool {0} is contributed twice")]
    Twice(String),
}

#[derive(Debug)]
pub(crate) struct Tools(Vec<AgentTool>);

impl Tools {
    pub(crate) fn of(contributed: Vec<AgentTool>) -> Result<Self, ToolError> {
        for (position, tool) in contributed.iter().enumerate() {
            let name = tool.name();
            if !named(name) {
                return Err(ToolError::Name(name.to_owned()));
            }
            if contributed[..position]
                .iter()
                .any(|other| other.name() == name)
            {
                return Err(ToolError::Twice(name.to_owned()));
            }
        }
        Ok(Self(contributed))
    }

    fn run(&self, name: &str) -> ExitCode {
        match self.0.iter().find(|tool| tool.name() == name) {
            Some(tool) => tool.run(),
            None => {
                eprintln!("error: {name:?} is not a tool of a product this binary carries");
                ExitCode::from(EXIT_USAGE)
            }
        }
    }
}

fn named(name: &str) -> bool {
    name.len() <= NAME_LIMIT
        && name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

impl Runtime {
    pub(crate) fn agent_tool(&self, args: &AgentToolArgs) -> Result<ExitCode, Error> {
        let name = args.words.first().cloned().unwrap_or_default();
        Ok(match Tools::of(self.host_catalogue()?.tools) {
            Ok(tools) => tools.run(&name.to_string_lossy()),
            Err(error) => {
                eprintln!("error: {}", describe(&error));
                ExitCode::FAILURE
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use clap::FromArgMatches;
    use keel_sdk::prelude::*;

    use super::*;
    use crate::cli::{Cli, Command};

    fn seven() -> ExitCode {
        ExitCode::from(7)
    }

    fn init(r: &mut Registrar) -> Result<()> {
        r.contribute(AgentTool::new("probe.seven", seven));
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

    #[test]
    fn a_tool_is_run_by_its_name_whatever_follows_it_and_an_unknown_one_exits_with_64() {
        let runtime = Runtime::new().product(&PROBE);
        for (line, code) in [
            ("keel agent-tool probe.seven", 7),
            ("keel agent-tool probe.seven send --limit 5 --help", 7),
            ("keel agent-tool probe.eight send", EXIT_USAGE),
            ("keel agent-tool probe", EXIT_USAGE),
        ] {
            let words: Vec<OsString> = line.split(' ').map(OsString::from).collect();
            let matches = runtime.matched(&mut runtime.known().unwrap(), &words);
            let cli = Cli::from_arg_matches(&matches.unwrap()).unwrap();
            let Command::AgentTool(args) = cli.command else {
                panic!("{line} is parsed as another command");
            };
            assert_eq!(
                runtime.agent_tool(&args).unwrap(),
                ExitCode::from(code),
                "{line}"
            );
        }
    }

    #[test]
    fn a_tool_has_a_name_of_its_own_and_one_a_job_can_carry() {
        let of = |names: &[&str]| {
            let tools = names.iter().map(|name| AgentTool::new(name, seven));
            Tools::of(tools.collect()).map(|tools| tools.0.len())
        };
        let long = "a".repeat(NAME_LIMIT + 1);
        assert_eq!(of(&["vm.carry", "vm.read-disk", &long[1..]]), Ok(3));
        assert_eq!(
            of(&["vm.carry", "vm.carry"]),
            Err(ToolError::Twice("vm.carry".to_owned()))
        );
        for name in ["", "-x", "7z", "Vm.carry", "vm carry", "../vm", &long] {
            assert_eq!(of(&[name]), Err(ToolError::Name(name.to_owned())));
        }
    }
}
