use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};

use keel_containers_compose::{
    Input, Protocol, Refusal, Service, Source, Stack, StoredFile, Variable as Given,
    read as read_compose,
};
use serde_yaml_ng::Value;
use sha2::{Digest, Sha256};

use crate::fault::Fault;
use crate::manifest::{App, FieldKind, Manifest, Origin, Variable};

const APP: &str = "app.yaml";
const SETUP: &str = "setup.yaml";
const COMPOSE: &str = "compose.yaml";
const EXAMPLE_PORT: u16 = 23461;
const MEBIBYTE: u64 = 1 << 20;
const MARKER: &str = "keelsecret";

#[derive(Debug, Clone, Copy)]
pub struct Texts<'a> {
    pub id: &'a str,
    pub app: &'a str,
    pub setup: &'a str,
    pub compose: &'a str,
    pub files: &'a [(&'a str, &'a str)],
    pub revisions: &'a str,
}

#[must_use]
pub fn sum(texts: &Texts<'_>) -> String {
    let mut hash = Sha256::new();
    let files = texts.files.iter();
    let files = files.flat_map(|(name, content)| [*name, *content]);
    for text in [texts.app, texts.setup, texts.compose]
        .into_iter()
        .chain(files)
    {
        hash.update((text.len() as u64).to_be_bytes());
        hash.update(text.as_bytes());
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn read(texts: &Texts<'_>) -> Result<App, Vec<Fault>> {
    let manifest: Manifest = serde_yaml_ng::from_str(texts.app).map_err(|error| {
        vec![Fault::Unreadable {
            file: APP,
            reason: error.to_string(),
        }]
    })?;
    let mut faults = Vec::new();
    if manifest.id != texts.id {
        faults.push(Fault::Id {
            expected: texts.id.to_owned(),
            found: manifest.id.clone(),
        });
    }
    let app = manifest.into_app(texts.files, texts.setup, texts.compose, &mut faults);
    recorded(&app, texts, &mut faults);
    used(&app, &mut faults);
    let setup = stack(&app, SETUP, &mut faults);
    let compose = stack(&app, COMPOSE, &mut faults);
    if let (Some(setup), Some(compose)) = (setup, compose) {
        for (file, stack) in [(SETUP, &setup), (COMPOSE, &compose)] {
            services(file, stack, &mut faults);
            secrets(file, stack, &mut faults);
            names(&app, file, stack, &mut faults);
        }
        memory(&app, &compose, &mut faults);
        ports(&app, &setup, &compose, &mut faults);
        shared(&app, &mut faults);
        volumes(&app, &setup, &compose, &mut faults);
    }
    if faults.is_empty() {
        Ok(app)
    } else {
        Err(faults)
    }
}

fn recorded(app: &App, texts: &Texts<'_>, faults: &mut Vec<Fault>) {
    let revision = app.revision;
    if revision == 0 {
        faults.push(Fault::RevisionZero);
        return;
    }
    let found = sum(texts);
    let line = format!("{} {revision} {found}", texts.id);
    let number = revision.to_string();
    let mut sums = texts.revisions.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        let is_it = words.next() == Some(texts.id) && words.next() == Some(number.as_str());
        is_it.then(|| words.next().unwrap_or_default())
    });
    match sums.next() {
        None => faults.push(Fault::Unrecorded { revision, line }),
        Some(first) if first != found || sums.any(|other| other != found) => {
            faults.push(Fault::Changed { revision, line });
        }
        Some(_) => {}
    }
}

fn referenced(text: &str) -> BTreeSet<&str> {
    let mut found = BTreeSet::new();
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('$') {
            rest = after;
            continue;
        }
        let name = rest.strip_prefix('{').unwrap_or(rest);
        let end = name
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(name.len());
        if end > 0 && !name.starts_with(|c: char| c.is_ascii_digit()) {
            found.insert(&name[..end]);
        }
    }
    found
}

fn used(app: &App, faults: &mut Vec<Fault>) {
    let setup = referenced(&app.setup);
    let compose = referenced(&app.compose);
    for (file, names) in [(SETUP, &setup), (COMPOSE, &compose)] {
        for name in names {
            if !app.variables.contains_key(*name) {
                faults.push(Fault::Undeclared {
                    file,
                    name: (*name).to_owned(),
                });
            }
        }
    }
    for (name, variable) in &app.variables {
        if variable.setup_only && compose.contains(name.as_str()) {
            faults.push(Fault::SetupVariable { name: name.clone() });
        }
        if !setup.contains(name.as_str()) && !compose.contains(name.as_str()) {
            faults.push(Fault::Unused { name: name.clone() });
        }
    }
}

fn example(app: &App, index: usize, variable: &Variable) -> String {
    match &variable.origin {
        Origin::Domain => "app.example.com".to_owned(),
        Origin::Port => EXAMPLE_PORT.to_string(),
        Origin::Given { value } => value.clone(),
        Origin::Field { field } => {
            let kind = app.fields.iter().find(|one| one.name == *field);
            match kind.map(|one| one.kind) {
                Some(FieldKind::Email) => "person@example.com",
                Some(FieldKind::Login) => "keeper",
                _ => "Example",
            }
            .to_owned()
        }
        Origin::Generated { length, .. } => {
            let mut value = format!("{MARKER}{index}");
            while value.len() < *length {
                value.push('z');
            }
            value
        }
    }
}

fn example_name(app: &App) -> String {
    format!("{}-2", app.id)
}

pub(crate) fn composed(
    app: &App,
    name: &str,
    first: bool,
    variables: &[Given],
) -> Result<Stack, Vec<Refusal>> {
    let files = app.files.iter();
    let shipped: Vec<_> = files
        .filter(|shipped| first || !shipped.setup_only)
        .map(|shipped| {
            let mut hash = Sha256::new();
            hash.update(shipped.content.as_bytes());
            let mark: String = hash
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            (shipped, mark)
        })
        .collect();
    let files: Vec<StoredFile<'_>> = shipped
        .iter()
        .map(|(shipped, mark)| StoredFile {
            name: &shipped.name,
            content: shipped.content.as_bytes(),
            sha256: mark,
            secret: false,
        })
        .collect();
    read_compose(&Input {
        text: if first { &app.setup } else { &app.compose },
        name,
        variables,
        files: &files,
        adopting: false,
    })
}

fn stack(app: &App, file: &'static str, faults: &mut Vec<Fault>) -> Option<Stack> {
    let first = file == SETUP;
    let variables: Vec<Given> = app
        .variables
        .iter()
        .enumerate()
        .filter(|(_, (_, variable))| first || !variable.setup_only)
        .map(|(index, (name, variable))| Given {
            name: name.clone(),
            value: example(app, index, variable),
            secret: variable.is_secret(),
        })
        .collect();
    match composed(app, &example_name(app), first, &variables) {
        Ok(stack) => {
            faults.extend(stack.notes.iter().map(|note| Fault::Refused {
                file,
                refusal: format!("line {}: {}", note.line, note.key),
            }));
            Some(stack)
        }
        Err(refusals) => {
            faults.extend(refusals.iter().map(|refusal| Fault::Refused {
                file,
                refusal: format!("{refusal} {:?}", refusal.params),
            }));
            None
        }
    }
}

fn services(file: &'static str, stack: &Stack, faults: &mut Vec<Fault>) {
    for service in &stack.services {
        let name = || service.name.clone();
        if service.image.tag.is_none() || service.image.digest.is_none() {
            faults.push(Fault::Image {
                file,
                service: name(),
            });
        }
        if service.memory.is_none() {
            faults.push(Fault::NoMemoryLimit {
                file,
                service: name(),
            });
        }
        if !service.capabilities.is_empty() {
            faults.push(Fault::Capabilities {
                file,
                service: name(),
            });
        }
        let has_folder = service.mounts.iter().any(|mount| {
            matches!(
                mount.source,
                Source::Folder { .. } | Source::ServerFolder { .. }
            )
        });
        if has_folder {
            faults.push(Fault::Folder {
                file,
                service: name(),
            });
        }
    }
}

fn secrets(file: &'static str, stack: &Stack, faults: &mut Vec<Fault>) {
    for service in &stack.services {
        let mut rest: Service = service.clone();
        rest.variables.clear();
        let shown = format!("{rest:?}");
        if shown.contains("Value(secret)") || shown.contains(MARKER) {
            faults.push(Fault::SecretOutsideEnvironment {
                file,
                service: rest.name,
            });
        }
    }
}

fn names(app: &App, file: &'static str, stack: &Stack, faults: &mut Vec<Fault>) {
    let set = example_name(app);
    let volumes = stack.volumes.iter().map(|one| (&one.key, &one.name));
    let networks = stack.networks.iter().map(|one| (&one.key, &one.name));
    for (key, name) in volumes.chain(networks) {
        if *name != format!("{set}_{key}") {
            faults.push(Fault::OwnName {
                file,
                name: name.clone(),
            });
        }
    }
}

fn memory(app: &App, compose: &Stack, faults: &mut Vec<Fault>) {
    let bytes = compose
        .services
        .iter()
        .filter_map(|service| service.memory)
        .fold(0u64, u64::saturating_add);
    let total = bytes.div_ceil(MEBIBYTE);
    if total > app.memory.least {
        faults.push(Fault::Memory {
            total,
            least: app.memory.least,
        });
    }
}

fn ports(app: &App, setup: &Stack, compose: &Stack, faults: &mut Vec<Fault>) {
    let published = app.publish.service.as_str();
    for (file, stack) in [(SETUP, setup), (COMPOSE, compose)] {
        for service in &stack.services {
            let is_published = file == COMPOSE && service.name == published;
            if !is_published && !service.ports.is_empty() {
                faults.push(Fault::Port {
                    file,
                    service: service.name.clone(),
                });
            }
        }
    }
    let Some(service) = compose.services.iter().find(|one| one.name == published) else {
        faults.push(Fault::NoPublishedService {
            service: published.to_owned(),
        });
        return;
    };
    let is_the_one = match service.ports.as_slice() {
        [port] => {
            port.address == Some(IpAddr::V4(Ipv4Addr::LOCALHOST))
                && port.published == Some(EXAMPLE_PORT)
                && port.target == app.publish.port
                && port.protocol == Protocol::Tcp
        }
        _ => false,
    };
    if !is_the_one {
        faults.push(Fault::Port {
            file: COMPOSE,
            service: service.name.clone(),
        });
    }
    let is_checked = service.health.as_ref().is_some_and(|health| {
        health
            .test
            .first()
            .is_some_and(|kind| kind.expose() != "NONE")
    });
    if !is_checked {
        faults.push(Fault::NoHealthcheck {
            service: service.name.clone(),
        });
    }
}

fn sections(file: &'static str, text: &str, faults: &mut Vec<Fault>) -> BTreeMap<String, Value> {
    let parsed: Result<Value, _> = serde_yaml_ng::from_str(text);
    let root = match parsed {
        Ok(root) => root,
        Err(error) => {
            faults.push(Fault::Unreadable {
                file,
                reason: error.to_string(),
            });
            return BTreeMap::new();
        }
    };
    let mut found = BTreeMap::new();
    for section in ["services", "volumes"] {
        let entries = root.get(section).and_then(Value::as_mapping);
        for (key, value) in entries.into_iter().flatten() {
            if let Some(key) = key.as_str() {
                found.insert(format!("{section}.{key}"), value.clone());
            }
        }
    }
    found
}

fn shared(app: &App, faults: &mut Vec<Fault>) {
    let setup = sections(SETUP, &app.setup, faults);
    let compose = sections(COMPOSE, &app.compose, faults);
    for (name, value) in &setup {
        if compose.get(name).is_some_and(|other| other != value) {
            faults.push(Fault::Differs { name: name.clone() });
        }
    }
}

fn volumes(app: &App, setup: &Stack, compose: &Stack, faults: &mut Vec<Fault>) {
    let skipped = app.copy.skip.iter().map(|one| one.name.as_str());
    let listed: BTreeSet<&str> = app
        .copy
        .volumes
        .iter()
        .map(String::as_str)
        .chain(skipped)
        .collect();
    let kept: BTreeSet<&str> = compose
        .volumes
        .iter()
        .map(|volume| volume.key.as_str())
        .collect();
    let all: BTreeSet<&str> = setup
        .volumes
        .iter()
        .map(|volume| volume.key.as_str())
        .chain(kept.iter().copied())
        .collect();
    for name in all.difference(&listed) {
        faults.push(Fault::UncopiedVolume {
            name: (*name).to_owned(),
        });
    }
    for name in listed.difference(&kept) {
        faults.push(Fault::UnknownVolume {
            name: (*name).to_owned(),
        });
    }
    for one in &app.copy.skip {
        if one.reason.trim().is_empty() {
            faults.push(Fault::NoReason {
                name: one.name.clone(),
            });
        }
    }
}
