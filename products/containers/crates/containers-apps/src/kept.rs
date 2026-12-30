use std::collections::BTreeMap;
use std::net::SocketAddr;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use keel_containers_compose::Variable as Given;
use keel_containers_core::api::Present;

use crate::advance::{Phase, Stack, variables};
use crate::check::composed;
use crate::entity::{Open, Options, app};
use crate::manifest::{App, AppFile, Origin, Variable};

const UNREADABLE: &str = "containers.app.error.answer";
const NEVER_APPLIED: &str = "nothing was applied to the stack";

pub(crate) fn described(row: &app::Model, cipher: &dyn SecretCipher) -> Result<App> {
    let sealed = row.kept_sealed.as_ref();
    let plain = cipher.open(sealed.unwrap_or(&row.description_sealed))?;
    serde_json::from_slice(&plain).map_err(|_| KeelError::internal(UNREADABLE))
}

pub(crate) fn sealed(app: &App, cipher: &dyn SecretCipher) -> Result<String> {
    cipher.seal(&serde_json::to_vec(app)?)
}

pub(crate) struct Kept {
    pub(crate) app: App,
    pub(crate) opens: Vec<Open>,
}

pub(crate) fn as_it_ran(
    app: &App,
    row: &app::Model,
    options: &Options,
    stack: Stack,
    members: &[Present],
    cipher: &dyn SecretCipher,
) -> std::result::Result<Kept, String> {
    let app = changed(app, &options.fields, stack)?;
    let given = variables(cipher, &app, row, options, Phase::Work);
    let given = given.map_err(|error| error.to_string())?;
    let wanted = opens(&app, &row.name, &given)?;
    let opens = agreed(wanted, members)?;
    Ok(Kept { app, opens })
}

pub(crate) fn still_stands(kept: &App, opens: &[Open], stack: &Stack, members: &[Present]) -> bool {
    stack.applied_file.as_deref() == Some(kept.compose.as_str())
        && opens.iter().all(|one| {
            let mut own = members.iter().filter(|member| {
                member.engine_id.is_some()
                    && member.service.as_deref() == Some(one.service.as_str())
            });
            own.all(|member| one.is_held_by(member))
        })
}

fn agreed(wanted: Vec<Open>, members: &[Present]) -> std::result::Result<Vec<Open>, String> {
    let is_new = |one: &&Open| !members.iter().any(|member| one.is_held_by(member));
    match wanted.iter().find(is_new) {
        Some(one) => Err(format!(
            "{} was not open at {}",
            one.service,
            SocketAddr::new(one.address, one.port)
        )),
        None => Ok(wanted),
    }
}

fn changed(
    app: &App,
    fields: &BTreeMap<String, String>,
    stack: Stack,
) -> std::result::Result<App, String> {
    let compose = stack.applied_file.ok_or_else(|| NEVER_APPLIED.to_owned())?;
    let unread = |name: &str| format!("{name} is a secret");
    let mut variables = app.variables.clone();
    for one in stack.variables {
        let known = app.variables.get(&one.name);
        let origin = match (known, one.value) {
            (Some(known), None) if !known.setup_only && known.is_secret() => known.origin.clone(),
            (_, None) => return Err(unread(&one.name)),
            (Some(known), Some(value)) if is_as_told(known, &value, fields) => known.origin.clone(),
            (_, Some(value)) => Origin::Given { value },
        };
        let variable = Variable {
            origin,
            setup_only: false,
        };
        variables.insert(one.name, variable);
    }
    let mut files = app.files.clone();
    for file in stack.files {
        let content = file.content.ok_or_else(|| unread(&file.name))?;
        files.retain(|one| one.name != file.name);
        files.push(AppFile {
            name: file.name,
            setup_only: false,
            content,
        });
    }
    Ok(App {
        variables,
        files,
        compose,
        ..app.clone()
    })
}

fn opens(app: &App, name: &str, given: &[Given]) -> std::result::Result<Vec<Open>, String> {
    let read = composed(app, name, false, given);
    let stack = read.map_err(|refusals| {
        let first = refusals.first();
        first.map(ToString::to_string).unwrap_or_default()
    })?;
    let mut opens = Vec::new();
    for service in &stack.services {
        for port in &service.ports {
            let Some(address) = port.address.filter(|address| !address.is_loopback()) else {
                continue;
            };
            opens.push(Open {
                service: service.name.clone(),
                address,
                port: port.published.unwrap_or_default(),
                target: port.target,
                protocol: port.protocol.as_str().to_owned(),
            });
        }
    }
    Ok(opens)
}

fn is_as_told(known: &Variable, value: &str, fields: &BTreeMap<String, String>) -> bool {
    match &known.origin {
        Origin::Domain | Origin::Port => true,
        Origin::Field { field } => fields.get(field).is_some_and(|told| told == value),
        Origin::Given { value: given } => given == value,
        Origin::Generated { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use std::slice;

    use keel_containers_core::api::HostPort;

    use super::*;
    use crate::manifest::{Backup, Category, Field, FieldKind, Memory, Publish, Skipped, Update};
    use crate::shipped::catalog;

    const FROZEN: &str = include_str!("../tests/kept.json");
    const SITE: &str = "- site:/var/www/html\n";
    const PORT: &str = r#""127.0.0.1:${PORT}:80""#;

    fn shipped(id: &str) -> App {
        let mut apps = catalog().apps.into_iter();
        apps.find(|app| app.id == id).expect("the application")
    }

    fn gitea() -> App {
        shipped("gitea")
    }

    fn stack_of(applied: &str, variables: Value, files: Value) -> Stack {
        let stack = json!({
            "revision": 7, "error": null, "file": "a draft",
            "appliedFile": applied, "operation": null, "canDelete": false, "volumes": [],
            "variables": variables, "files": files,
        });
        serde_json::from_value(stack).expect("a stack")
    }

    fn stack(variables: Value, files: Value) -> Stack {
        stack_of("what ran", variables, files)
    }

    fn given(app: &App) -> Vec<Given> {
        let names = app.variables.iter().filter(|(_, one)| !one.setup_only);
        names
            .map(|(name, one)| Given {
                name: name.clone(),
                value: "20000".to_owned(),
                secret: one.is_secret(),
            })
            .collect()
    }

    fn open(address: &str, port: u16) -> Open {
        Open {
            service: "web".to_owned(),
            address: address.parse().expect("an address"),
            port,
            target: 22,
            protocol: "tcp".to_owned(),
        }
    }

    fn member(service: &str, address: &str, port: u16, target: &str) -> Present {
        Present {
            id: "1".to_owned(),
            name: "gitea-web".to_owned(),
            project: Some("gitea".to_owned()),
            service: Some(service.to_owned()),
            engine_id: Some("new".to_owned()),
            number: None,
            is_own: true,
            is_running: false,
            want: None,
            status: "exited".to_owned(),
            health: None,
            exit_code: None,
            cpu: None,
            memory_used: None,
            ports: vec![HostPort {
                address: address.to_owned(),
                server_port: port,
                container_port: target.to_owned(),
            }],
            is_busy: false,
        }
    }

    #[test]
    fn what_was_changed_by_hand_is_kept_and_a_secret_nobody_can_read_is_not_guessed() {
        let app = gitea();
        let mut variables = app.variables.iter();
        let generated = variables.find(|(_, one)| one.is_secret() && !one.setup_only);
        let (secret, _) = generated.expect("a generated variable");
        let variables = json!([
            { "name": secret, "value": null },
            { "name": "THEME", "value": "dark" },
        ]);
        let files = json!([{ "name": "app.ini", "content": "a = 1" }]);
        let kept = changed(&app, &BTreeMap::new(), stack(variables, files)).expect("the text");
        assert_eq!(kept.compose, "what ran");
        assert_eq!(kept.variables[secret], app.variables[secret]);
        let theme = Origin::Given {
            value: "dark".to_owned(),
        };
        assert_eq!(kept.variables["THEME"].origin, theme);
        let ini = kept.files.iter().find(|file| file.name == "app.ini");
        assert_eq!(ini.expect("the file").content, "a = 1");

        let variables = json!([{ "name": "TOKEN", "value": null }]);
        let refused = changed(&app, &BTreeMap::new(), stack(variables, json!([])));
        assert_eq!(refused.err().as_deref(), Some("TOKEN is a secret"));
        for no_secret_of_this_phase in ["ADMIN_PASSWORD", "DOMAIN", "PORT"] {
            assert!(app.variables.contains_key(no_secret_of_this_phase));
            let hidden = json!([{ "name": no_secret_of_this_phase, "value": null }]);
            let refused = changed(&app, &BTreeMap::new(), stack(hidden, json!([])));
            let told = format!("{no_secret_of_this_phase} is a secret");
            assert_eq!(refused.err(), Some(told));
        }
        let mut draft = stack(json!([]), json!([]));
        draft.applied_file = None;
        let refused = changed(&app, &BTreeMap::new(), draft);
        assert_eq!(refused.err().as_deref(), Some(NEVER_APPLIED));
    }

    #[test]
    fn what_a_draft_took_away_is_that_of_the_catalogue_and_what_it_gives_wins() {
        let app = shipped("wordpress");
        let files = json!([{ "name": "limits.ini", "content": "memory_limit = 1G" }]);
        let draft = stack_of(&app.compose, json!([]), files);
        let kept = changed(&app, &BTreeMap::new(), draft).expect("the text");
        assert_eq!(kept.variables, app.variables);
        assert_eq!(kept.files.len(), app.files.len());
        let content = |app: &App, name: &str| {
            let mut files = app.files.iter();
            let file = files.find(|file| file.name == name);
            file.expect("the file").content.clone()
        };
        assert_eq!(content(&kept, "limits.ini"), "memory_limit = 1G");
        assert_eq!(
            content(&kept, "workers.conf"),
            content(&app, "workers.conf")
        );
        assert_eq!(opens(&kept, "wordpress", &given(&kept)), Ok(Vec::new()));
    }

    #[test]
    fn a_text_that_needs_what_is_not_there_does_not_come_back() {
        let app = shipped("wordpress");
        let with = |from: &str, to: String| {
            assert!(app.compose.contains(from), "{from}");
            let compose = app.compose.replacen(from, &to, 1);
            let app = App {
                compose,
                ..app.clone()
            };
            opens(&app, "wordpress", &given(&app))
        };
        let domain = "KEEL_DOMAIN: ${DOMAIN}";
        let refused = with(domain, format!("{domain}\n      THEME: ${{THEME}}"));
        let refused = refused.expect_err("a variable is missing");
        assert!(refused.contains("unknown_variable"), "{refused}");
        let filled = with(domain, format!("{domain}\n      THEME: ${{THEME:-dark}}"));
        assert_eq!(filled, Ok(Vec::new()));
        let mounted = with(
            SITE,
            format!("{SITE}      - ./extra.ini:/etc/extra.ini:ro\n"),
        );
        let refused = mounted.expect_err("a file is missing");
        assert!(refused.contains("missing_file"), "{refused}");
        let ports = format!("{PORT}, \"203.0.113.10:2222:22\", \"[2001:db8::10]:2223:22/udp\"");
        let udp = Open {
            protocol: "udp".to_owned(),
            ..open("2001:db8::10", 2223)
        };
        assert_eq!(with(PORT, ports), Ok(vec![open("203.0.113.10", 2222), udp]));
    }

    #[test]
    fn only_a_port_the_applied_text_held_is_agreed_to() {
        let wanted = || vec![open("203.0.113.10", 2222)];
        let held = [member("web", "203.0.113.10", 2222, "22/tcp")];
        assert_eq!(agreed(wanted(), &held), Ok(wanted()));
        assert_eq!(agreed(Vec::new(), &[]), Ok(Vec::new()));
        for other in [
            member("db", "203.0.113.10", 2222, "22/tcp"),
            member("web", "127.0.0.1", 2222, "22/tcp"),
            member("web", "203.0.113.10", 2223, "22/tcp"),
            member("web", "203.0.113.10", 2222, "22/udp"),
            member("web", "", 2222, "22/tcp"),
        ] {
            let refused = agreed(wanted(), slice::from_ref(&other));
            assert!(refused.is_err(), "{other:?}");
        }
        assert!(agreed(wanted(), &[]).is_err());
    }

    #[test]
    fn what_was_decided_stands_until_something_else_is_applied() {
        let kept = App {
            compose: "what ran".to_owned(),
            ..gitea()
        };
        let opens = [open("203.0.113.10", 2222)];
        let ran = |applied: &str| stack_of(applied, json!([]), json!([]));
        let stands = |applied: &str, members: &[Present]| {
            still_stands(&kept, &opens, &ran(applied), members)
        };
        let closed = Present {
            ports: Vec::new(),
            ..member("web", "", 0, "")
        };
        let gone = Present {
            engine_id: None,
            ..closed.clone()
        };
        let other = member("db", "127.0.0.1", 5432, "5432/tcp");
        let held = member("web", "203.0.113.10", 2222, "22/tcp");
        for left in [vec![], vec![gone], vec![other.clone()], vec![other, held]] {
            assert!(stands("what ran", &left), "{left:?}");
        }
        assert!(!stands("what ran", &[closed]));
        assert!(!stands("what runs now", &[]));
    }

    #[test]
    fn a_description_sealed_by_an_earlier_release_is_read_as_it_was() {
        let text = |text: &str| text.to_owned();
        let field = |name: &str, kind, max, default: Option<&str>| Field {
            name: text(name),
            kind,
            max,
            default: default.map(str::to_owned),
        };
        let variable = |name: &str, origin, setup_only| {
            let variable = Variable { origin, setup_only };
            (text(name), variable)
        };
        let secret = |length, shown_to_admin| Origin::Generated {
            length,
            shown_to_admin,
        };
        let login = Origin::Field {
            field: text("adminLogin"),
        };
        let theme = Origin::Given {
            value: text("dark"),
        };
        let file = |name: &str, setup_only, content: &str| AppFile {
            name: text(name),
            setup_only,
            content: text(content),
        };
        let wanted = App {
            id: text("example"),
            revision: 3,
            version: text("1.2.3"),
            name: text("Example"),
            category: Category::Site,
            website: text("https://example.org"),
            license: text("MIT"),
            memory: Memory {
                least: 900,
                advised: 1800,
            },
            disk: 1024,
            fields: vec![
                field("title", FieldKind::Text, Some(80), Some("Example")),
                field("adminLogin", FieldKind::Login, None, None),
                field("adminEmail", FieldKind::Email, None, None),
            ],
            variables: BTreeMap::from([
                variable("ADMIN_LOGIN", login, true),
                variable("ADMIN_PASSWORD", secret(24, true), true),
                variable("DOMAIN", Origin::Domain, false),
                variable("PORT", Origin::Port, false),
                variable("SECRET_KEY", secret(64, false), false),
                variable("THEME", theme, false),
            ]),
            files: vec![
                file("setup.sh", true, "exit 0\n"),
                file("app.ini", false, "a = 1\n"),
            ],
            publish: Publish {
                service: text("web"),
                port: 3000,
                sign_in: text("/login"),
            },
            copy: Backup {
                volumes: vec![text("data")],
                stop: true,
                skip: vec![Skipped {
                    name: text("cache"),
                    reason: text("made again by the application"),
                }],
            },
            update: Update {
                from: 1,
                major: false,
            },
            setup: text("services: {}\n"),
            compose: text("services: { web: {} }\n"),
        };
        let read: App = serde_json::from_str(FROZEN).expect("the description");
        assert_eq!(read, wanted);
        let mut frozen: Value = serde_json::from_str(FROZEN).expect("the description");
        for (category, wanted) in [("files", Category::Files), ("code", Category::Code)] {
            frozen["category"] = json!(category);
            let read: App = serde_json::from_value(frozen.clone()).expect("the description");
            assert_eq!(read.category, wanted);
        }
    }

    #[test]
    fn a_kept_description_is_read_back_as_it_was() {
        let app = gitea();
        let text = serde_json::to_vec(&app).expect("the description");
        let read: App = serde_json::from_slice(&text).expect("the description");
        assert_eq!(read, app);
    }
}
