use std::fs;
use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use keel_sdk::AgentConsole;
use keel_sdk::serde_json::json;

use super::Commands;
use super::console::{Console, Site, plain};

const PRODUCT: &str = "host";
const PROBE: &str = "host.system.info";
const LIMIT: Duration = Duration::from_secs(10);
const BIN: &str = "bin";
const VERSIONS: &str = "versions";
const BINARY: &str = "keel";

pub(super) fn run(site: &Site<'_>, commands: &Commands) -> ExitCode {
    let agent = Console::new(site, PRODUCT).answers_within(LIMIT);
    let mut code = ExitCode::SUCCESS;
    match agent.exchange(PROBE, &json!({})) {
        Ok(Ok(_)) => agent.say(&format!("agent: answers on {}", site.socket.display())),
        Ok(Err(error)) => agent.say(&format!(
            "agent: answers on {}, with an error: {error}",
            site.socket.display()
        )),
        Err(error) => {
            agent.say(&format!("agent: does not answer: {}", error.detail()));
            code = ExitCode::FAILURE;
        }
    }
    agent.say(&format!(
        "versions: current {}, previous {}",
        version(&site.opt, "current"),
        version(&site.opt, "previous")
    ));
    for block in commands.blocks() {
        let console = Console::new(site, block.product()).answers_within(LIMIT);
        if let Err(error) = block.run(&console, &[]) {
            let line = plain(&format!("error: {}: {error}", block.product()));
            site.terminal.complain(&line);
            code = ExitCode::FAILURE;
        }
    }
    code
}

fn version(opt: &Path, link: &str) -> String {
    let path = opt.join(BIN).join(link);
    let target = match fs::read_link(&path) {
        Ok(target) => target,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return "none".to_owned(),
        Err(error) => return format!("unknown ({}: {error})", path.display()),
    };
    let versions = opt.join(VERSIONS);
    target
        .parent()
        .filter(|dir| dir.parent() == Some(versions.as_path()))
        .filter(|dir| target == dir.join(BINARY))
        .and_then(Path::file_name)
        .map_or_else(
            || {
                format!(
                    "unknown ({} points at {})",
                    path.display(),
                    target.display()
                )
            },
            |version| version.display().to_string(),
        )
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use keel_host_agent::{Access, Agent, Operation, Policy};
    use keel_sdk::AgentCommand;
    use nix::unistd::geteuid;
    use tokio::sync::oneshot;

    use super::super::console::testing::Transcript;
    use super::*;

    fn block(product: &str) -> AgentCommand {
        let id = product.to_owned();
        AgentCommand::new(product, "status", "", move |console, args| {
            assert!(args.is_empty());
            console.say(&format!("{id}: from the files"));
            let answer = console.call("probe.look", json!({}))?;
            console.say(&format!("{id}: {answer}"));
            Ok(())
        })
    }

    #[test]
    fn the_status_adds_the_block_of_each_product_to_what_the_agent_and_the_files_say() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("bin")).unwrap();
        let current = root.join("versions/0.9.0/keel");
        symlink(current, root.join("bin/current")).unwrap();
        let socket = root.join("agent.sock");
        let policy = root.join("agent.yaml");
        fs::write(
            &policy,
            "policy:\n  products:\n    vm: { classes: { probe: {} } }\n",
        )
        .unwrap();
        let look = Operation::new("probe.look", "probe", |call, _| {
            Ok(json!({ "product": call.product() }))
        })
        .access(|_| Ok(Access::Read));
        let agent = Agent::new(
            Policy::load(&policy).unwrap(),
            geteuid().as_raw(),
            root.join("templates"),
        )
        .extend(vec![look], Vec::new())
        .unwrap();
        let executor = tokio::runtime::Runtime::new().unwrap();
        let bound = executor.block_on(agent.bind(&socket)).unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let served = executor.spawn(bound.serve(async {
            stopped.await.ok();
        }));

        let commands = Commands::of(vec![block("vm"), block("dns")]).unwrap();
        let status = || {
            let terminal = Transcript::default();
            let site = Site::new(
                socket.clone(),
                root.to_owned(),
                geteuid().as_raw(),
                &terminal,
            )
            .unwrap();
            let code = run(&site, &commands);
            drop(site);
            (
                code,
                terminal.said.into_inner(),
                terminal.complaints.into_inner(),
            )
        };
        let (code, said, complaints) = status();
        assert_eq!(code, ExitCode::FAILURE);
        assert_eq!(
            said,
            [
                format!("agent: answers on {}", socket.display()),
                "versions: current 0.9.0, previous none".to_owned(),
                "dns: from the files".to_owned(),
                "vm: from the files".to_owned(),
                r#"vm: {"product":"vm"}"#.to_owned(),
            ]
        );
        assert_eq!(
            complaints,
            ["error: dns: host.error.policy: the product dns has no section in the policy"]
        );

        stop.send(()).unwrap();
        executor.block_on(served).unwrap();
        let (code, said, complaints) = status();
        assert_eq!(code, ExitCode::FAILURE);
        assert!(said[0].starts_with("agent: does not answer: "), "{said:?}");
        assert_eq!(
            said[1..],
            [
                "versions: current 0.9.0, previous none",
                "dns: from the files",
                "vm: from the files",
            ]
        );
        assert_eq!(complaints.len(), 2, "{complaints:?}");
    }

    #[test]
    fn a_version_is_read_from_a_link_into_the_versions_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("bin")).unwrap();
        for (target, shown) in [
            ("versions/0.9.0/keel", "0.9.0"),
            ("versions/0.9.0/other", "unknown"),
            ("elsewhere/0.9.0/keel", "unknown"),
        ] {
            symlink(root.join(target), root.join("bin/current")).unwrap();
            let version = version(root, "current");
            assert_eq!(version.split(' ').next(), Some(shown), "{target}");
            fs::remove_file(root.join("bin/current")).unwrap();
        }
        fs::write(root.join("bin/current"), "").unwrap();
        assert!(version(root, "current").starts_with("unknown ("));
        assert_eq!(version(root, "previous"), "none");
    }
}
