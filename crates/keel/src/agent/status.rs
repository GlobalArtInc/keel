use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use keel_host_agent::{DEFAULT_STATE, Node, NodeError, Updates};
use keel_sdk::AgentConsole;
use keel_sdk::chrono::{DateTime, SecondsFormat, Utc};
use keel_sdk::serde_json::{Map, Value, json};

use super::Commands;
use super::console::{Console, Site, plain};
use crate::privileged::DEFAULT_NODE;

const PRODUCT: &str = "host";
const PROBE: &str = "host.node.facts";
const LIMIT: Duration = Duration::from_secs(10);
const LINK_STATE: &str = "/var/lib/keel-link/state.json";

struct Files {
    node: PathBuf,
    state: PathBuf,
    link: PathBuf,
}

impl Default for Files {
    fn default() -> Self {
        Self {
            node: PathBuf::from(DEFAULT_NODE),
            state: PathBuf::from(DEFAULT_STATE),
            link: PathBuf::from(LINK_STATE),
        }
    }
}

pub(super) fn run(site: &Site<'_>, commands: &Commands) -> ExitCode {
    status(site, commands, &Files::default())
}

fn status(site: &Site<'_>, commands: &Commands, files: &Files) -> ExitCode {
    let agent = Console::new(site, PRODUCT).answers_within(LIMIT);
    let mut code = ExitCode::SUCCESS;
    let facts = match agent.exchange(PROBE, &json!({})) {
        Ok(Ok(facts)) => {
            agent.say(&format!("agent: answers on {}", site.socket.display()));
            facts
        }
        Ok(Err(error)) => {
            agent.say(&format!(
                "agent: answers on {}, with an error: {error}",
                site.socket.display()
            ));
            Value::Null
        }
        Err(error) => {
            agent.say(&format!("agent: does not answer: {}", error.detail()));
            code = ExitCode::FAILURE;
            Value::Null
        }
    };
    let node = Node::load(&files.node);
    let lines = [
        versions(&site.opt, &facts),
        link(&node, files),
        updates(&node, &Updates::read(&files.state)),
        policy(&facts),
    ];
    for line in lines.iter().flatten() {
        agent.say(line);
    }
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

fn versions(opt: &Path, facts: &Value) -> Vec<String> {
    let current = version(opt, "current");
    let mut line = format!(
        "versions: current {current}, previous {}",
        version(opt, "previous")
    );
    if let Some(running) = facts["version"]
        .as_str()
        .filter(|running| *running != current)
    {
        line.push_str(&format!(", and the agent that answers is {running}"));
    }
    vec![line]
}

fn version(opt: &Path, link: &str) -> String {
    match keel_host_agent::installed(opt, link) {
        Ok(Some(version)) => version,
        Ok(None) => "none".to_owned(),
        Err(detail) => format!("unknown ({detail})"),
    }
}

fn link(node: &Result<Option<Node>, NodeError>, files: &Files) -> Vec<String> {
    let node = match node {
        Ok(Some(node)) => node,
        Ok(None) => return vec!["link: none, this host is not a node of a cluster".to_owned()],
        Err(error) => return vec![format!("link: {error}")],
    };
    let named = match node.node {
        Some(id) => format!("link: the node {id} of the panel {}", node.panel),
        None => format!("link: not enrolled yet at the panel {}", node.panel),
    };
    let held = match keel_host_agent::state_file(&files.link) {
        Ok(Some(state)) => connection(&state),
        Ok(None) => "link: the service that holds it has not run yet".to_owned(),
        Err(failure) => format!("link: its state is not known: {}", failure.detail()),
    };
    let mut lines = vec![named, held];
    match keel_host_agent::last_contact(&files.state) {
        Ok(contact) => {
            let contact = contact.unwrap_or_default();
            lines.push(recorded(contact.recorded_at, contact.age));
            if let Some(at) = contact.revoked_at {
                lines.push(format!(
                    "link: the panel revoked this node at {}",
                    stamp(at)
                ));
            }
        }
        Err(failure) => lines.push(format!(
            "link: the last contact is not known: {}",
            failure.detail()
        )),
    }
    lines
}

fn connection(state: &Map<String, Value>) -> String {
    let field = |name: &str| state.get(name).unwrap_or(&Value::Null);
    let since = time(field("since"));
    match field("connected") {
        Value::Bool(true) => format!("link: connected since {since}"),
        Value::Bool(false) => format!(
            "link: not connected since {since}: {}",
            text(field("reason"))
        ),
        _ => "link: its state is not known".to_owned(),
    }
}

fn recorded(at: Option<DateTime<Utc>>, age: Option<Duration>) -> String {
    let Some(at) = at else {
        return "link: the panel has not recorded this node yet".to_owned();
    };
    let ago = match age {
        Some(age) => format!("{} s ago", age.as_secs()),
        None => "how long ago is not known, the clock has gone back since".to_owned(),
    };
    format!("link: last recorded by the panel at {}, {ago}", stamp(at))
}

fn updates(node: &Result<Option<Node>, NodeError>, updates: &Updates) -> Vec<String> {
    let is_node = !matches!(node, Ok(None));
    let nothing = |line: &str| is_node.then(|| line.to_owned());
    let trial = match &updates.trial {
        Some(trial) => Some(format!(
            "trial: {} instead of {} since {}, not confirmed yet",
            text(&trial["version"]),
            text(&trial["from"]),
            time(&trial["armedAt"])
        )),
        None => nothing("trial: none"),
    };
    let held = match &updates.held {
        Some(held) => Some(format!(
            "held: at {} by {} since {}",
            text(&held["version"]),
            text(&held["by"]),
            time(&held["at"])
        )),
        None => nothing("held: no"),
    };
    let last = updates.last.as_ref().map(|last| {
        format!(
            "last update: {} at {}, from {} to {}, reason {}",
            text(&last["outcome"]),
            time(&last["at"]),
            text(&last["from"]),
            text(&last["to"]),
            text(&last["reason"])
        )
    });
    [trial, held, last].into_iter().flatten().collect()
}

fn policy(facts: &Value) -> Vec<String> {
    vec![match facts.get("policyError") {
        Some(Value::Null) => "policy: read".to_owned(),
        Some(error) => format!("policy: not read: {}", text(error)),
        None => "policy: not known, the agent does not tell".to_owned(),
    }]
}

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "unknown".to_owned(),
        other => other.to_string(),
    }
}

fn time(value: &Value) -> String {
    value
        .as_i64()
        .and_then(DateTime::from_timestamp_millis)
        .map_or_else(|| text(value), stamp)
}

fn stamp(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::thread;

    use keel_sdk::{AgentCommand, serde_json};
    use nix::unistd::geteuid;

    use super::super::console::testing::Transcript;
    use super::*;

    const NODE: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z3";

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

    fn files(root: &Path) -> Files {
        Files {
            node: root.join("node.yaml"),
            state: root.to_owned(),
            link: root.join("state.json"),
        }
    }

    fn agent(socket: &Path, facts: Value, calls: usize) -> thread::JoinHandle<()> {
        let listener = UnixListener::bind(socket).unwrap();
        thread::spawn(move || {
            for _ in 0..calls {
                let mut stream = BufReader::new(listener.accept().unwrap().0);
                let mut request = String::new();
                stream.read_line(&mut request).unwrap();
                let request: Value = serde_json::from_str(&request).unwrap();
                let product = &request["product"];
                let answer = match (request["op"].as_str().unwrap(), product.as_str().unwrap()) {
                    ("host.node.facts", "host") => json!({ "ok": true, "data": facts }),
                    ("probe.look", "vm") => json!({ "ok": true, "data": { "product": "vm" } }),
                    _ => json!({
                        "ok": false,
                        "error": { "key": "host.error.policy", "detail": "no section" },
                    }),
                };
                let mut answer = answer;
                answer["id"] = request["id"].clone();
                writeln!(stream.get_mut(), "{answer}").unwrap();
            }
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
        let facts = json!({ "version": "0.8.0", "policyError": null, "later": 1 });
        let agent = agent(&socket, facts, 3);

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
            let code = status(&site, &commands, &files(root));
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
                "versions: current 0.9.0, previous none, and the agent that answers is 0.8.0"
                    .to_owned(),
                "link: none, this host is not a node of a cluster".to_owned(),
                "policy: read".to_owned(),
                "dns: from the files".to_owned(),
                "vm: from the files".to_owned(),
                r#"vm: {"product":"vm"}"#.to_owned(),
            ]
        );
        assert_eq!(complaints, ["error: dns: host.error.policy: no section"]);

        agent.join().unwrap();
        let (code, said, complaints) = status();
        assert_eq!(code, ExitCode::FAILURE);
        assert!(said[0].starts_with("agent: does not answer: "), "{said:?}");
        assert_eq!(
            said[1..],
            [
                "versions: current 0.9.0, previous none",
                "link: none, this host is not a node of a cluster",
                "policy: not known, the agent does not tell",
                "dns: from the files",
                "vm: from the files",
            ]
        );
        assert_eq!(complaints.len(), 2, "{complaints:?}");
    }

    #[test]
    fn a_node_tells_its_link_its_trial_and_its_hold_from_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let write = |name: &str, content: &str| fs::write(root.join(name), content).unwrap();
        let said = || {
            let node = Node::load(&root.join("node.yaml"));
            let mut lines = link(&node, &files(root));
            lines.extend(updates(&node, &Updates::read(root)));
            lines
        };
        let enrolling = "version: 1\npanel: panel.example.net:1501\nca: c\n";
        write("node.yaml", enrolling);
        assert_eq!(
            said(),
            [
                "link: not enrolled yet at the panel panel.example.net:1501",
                "link: the service that holds it has not run yet",
                "link: the panel has not recorded this node yet",
                "trial: none",
                "held: no",
            ]
        );
        write("node.yaml", &format!("{enrolling}node: {NODE}\n"));
        write(
            "state.json",
            r#"{ "version": 1, "connected": false, "since": 1800000000000, "reason": "refused" }"#,
        );
        write(
            "contact.json",
            r#"{ "version": 1, "recordedAt": 4000000000000, "bootId": null, "uptimeMs": null, "term": 1, "revokedAt": 1800000001000 }"#,
        );
        fs::create_dir(root.join("update")).unwrap();
        write(
            "update/trial.json",
            r#"{ "version": 1, "from": "0.8.0", "to": "0.9.0", "armedAt": 1800000002000 }"#,
        );
        write("update/held.json", "{}");
        write(
            "update/last.json",
            r#"{ "order": "o", "from": "0.8.0", "to": "0.9.0", "outcome": "returned", "reason": "no answer", "at": 1800000003000 }"#,
        );
        assert_eq!(
            said(),
            [
                "link: the node 01J9Q3W6B1R8N5X2K4T7M0V9Z3 of the panel panel.example.net:1501",
                "link: not connected since 2027-01-15T08:00:00Z: refused",
                "link: last recorded by the panel at 2096-10-02T07:06:40Z, how long ago is not known, the clock has gone back since",
                "link: the panel revoked this node at 2027-01-15T08:00:01Z",
                "trial: 0.9.0 instead of 0.8.0 since 2027-01-15T08:00:02Z, not confirmed yet",
                "held: at unknown by unknown since unknown",
                "last update: returned at 2027-01-15T08:00:03Z, from 0.8.0 to 0.9.0, reason no answer",
            ]
        );
        write("state.json", r#"{ "connected": true, "since": "noon" }"#);
        write("contact.json", "{}");
        let lines = said();
        assert_eq!(lines[1], "link: connected since noon");
        assert!(
            lines[2].starts_with("link: the last contact is not known: "),
            "{lines:?}"
        );
        write("node.yaml", "version: 2\n");
        let lines = said();
        assert!(lines[0].contains("is of the version 2"), "{lines:?}");
    }

    #[test]
    fn a_policy_the_node_could_not_read_is_told_with_its_reason() {
        let told = policy(&json!({ "policyError": "no such file" }));
        assert_eq!(told, ["policy: not read: no such file"]);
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
