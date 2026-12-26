use std::collections::BTreeSet;
use std::fmt;
use std::net::IpAddr;

use serde::Serialize;

use crate::diff::port_address;
use crate::image::Image;
use crate::refusal::shown;
use crate::stack::{Port, Protocol, Service, Source, Stack};
use crate::value::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub project: String,
    pub service: String,
    pub image: String,
    pub ports: Vec<RunningPort>,
    pub mounts: Vec<RunningMount>,
    pub variables: Vec<RunningVariable>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningPort {
    pub address: Option<IpAddr>,
    pub published: Option<u16>,
    pub target: u16,
    pub protocol: Protocol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunningMountKind {
    Volume,
    Bind,
    Tmpfs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningMount {
    pub kind: RunningMountKind,
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RunningVariable {
    pub name: String,
    pub value: Value,
}

impl fmt::Debug for RunningVariable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunningVariable")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Comparison {
    pub differences: Vec<Difference>,
    pub files: Vec<RunningFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunningFile {
    pub service: String,
    pub wanted: Source,
    pub source: String,
    pub target: String,
    pub line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DifferenceKind {
    Changed,
    OnlyInFile,
    OnlyRunning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Difference {
    pub kind: DifferenceKind,
    pub service: String,
    pub field: &'static str,
    pub name: Option<String>,
    pub file: Option<String>,
    pub running: Option<String>,
    pub line: usize,
}

struct Found<'a> {
    service: &'a Service,
    out: &'a mut Vec<Difference>,
    files: &'a mut Vec<RunningFile>,
}

impl Found<'_> {
    fn add(
        &mut self,
        field: &'static str,
        name: Option<&str>,
        file: Option<String>,
        running: Option<String>,
        line: usize,
    ) {
        let kind = match (&file, &running) {
            (Some(_), None) => DifferenceKind::OnlyInFile,
            (None, Some(_)) => DifferenceKind::OnlyRunning,
            _ => DifferenceKind::Changed,
        };
        self.out.push(Difference {
            kind,
            service: self.service.name.clone(),
            field,
            name: name.map(str::to_owned),
            file: file.map(|text| shown(&text)),
            running: running.map(|text| shown(&text)),
            line,
        });
    }

    fn line(&self, field: &str) -> usize {
        let line = self.service.lines.get(field).copied();
        line.unwrap_or(self.service.line)
    }
}

#[must_use]
pub fn against_running(stack: &Stack, running: &[Running]) -> Comparison {
    let mut out = Vec::new();
    let mut files = Vec::new();
    let project: Vec<&Running> = running
        .iter()
        .filter(|container| container.project == stack.name)
        .collect();
    for service in &stack.services {
        let mut found = Found {
            service,
            out: &mut out,
            files: &mut files,
        };
        let mut containers = project.iter().filter(|c| c.service == service.name);
        let Some(container) = containers.next() else {
            found.add(
                "services",
                None,
                Some(service.name.clone()),
                None,
                service.line,
            );
            continue;
        };
        let more = containers.count();
        if more > 0 {
            found.add(
                "scale",
                None,
                Some("1".to_owned()),
                Some((more + 1).to_string()),
                service.line,
            );
        }
        image(&mut found, container);
        ports(&mut found, container);
        mounts(&mut found, container);
        variables(&mut found, container);
    }
    let known: BTreeSet<&str> = stack.services.iter().map(|s| s.name.as_str()).collect();
    let extra: BTreeSet<&str> = project
        .iter()
        .map(|container| container.service.as_str())
        .filter(|name| !known.contains(name))
        .collect();
    out.extend(extra.into_iter().map(|name| Difference {
        kind: DifferenceKind::OnlyRunning,
        service: name.to_owned(),
        field: "services",
        name: None,
        file: None,
        running: Some(shown(name)),
        line: 1,
    }));
    Comparison {
        differences: out,
        files,
    }
}

fn image(found: &mut Found<'_>, container: &Running) {
    let file = &found.service.image;
    let same = Image::parse(&container.image).is_some_and(|running| running.same_as(file));
    if !same {
        let line = found.line("image");
        found.add(
            "image",
            None,
            Some(file.given.clone()),
            Some(container.image.clone()),
            line,
        );
    }
}

fn anywhere(address: Option<IpAddr>) -> Option<IpAddr> {
    address.filter(|address| !address.is_unspecified())
}

fn same_address(file: Option<IpAddr>, running: Option<IpAddr>) -> bool {
    match (file, running) {
        (Some(file), Some(running)) => file == running,
        _ => anywhere(file) == anywhere(running),
    }
}

fn ports(found: &mut Found<'_>, container: &Running) {
    let mut left: Vec<&RunningPort> = container.ports.iter().collect();
    let mut missing = Vec::new();
    for port in &found.service.ports {
        let before = left.len();
        left.retain(|running| {
            !(running.target == port.target
                && running.protocol == port.protocol
                && same_address(port.address, running.address)
                && (port.published.is_none() || running.published == port.published))
        });
        if left.len() == before {
            missing.push(port);
        }
    }
    let show = |port: &RunningPort| {
        port_address(&Port {
            address: anywhere(port.address),
            published: port.published,
            target: port.target,
            protocol: port.protocol,
            line: 0,
        })
    };
    let mut told = BTreeSet::new();
    for port in missing {
        let name = format!("{}/{}", port.target, port.protocol.as_str());
        let other = left
            .iter()
            .position(|running| running.target == port.target && running.protocol == port.protocol)
            .map(|index| show(left.remove(index)));
        found.add(
            "ports",
            Some(&name),
            Some(port_address(port)),
            other,
            port.line,
        );
    }
    let line = found.line("ports");
    for port in left {
        let name = format!("{}/{}", port.target, port.protocol.as_str());
        let address = show(port);
        if told.insert((name.clone(), address.clone())) {
            found.add("ports", Some(&name), None, Some(address), line);
        }
    }
}

fn mode(read_only: bool) -> &'static str {
    if read_only { ":ro" } else { "" }
}

fn mounts(found: &mut Found<'_>, container: &Running) {
    let service = found.service;
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for mount in &service.mounts {
        seen.insert(&mount.target);
        let running = container.mounts.iter().find(|m| m.target == mount.target);
        let (wanted, same) = match &mount.source {
            Source::Volume { name, .. } => (
                name.clone(),
                running.is_some_and(|m| m.kind == RunningMountKind::Volume && m.source == *name),
            ),
            Source::ServerFolder { path } => (
                path.clone(),
                running.is_some_and(|m| m.kind == RunningMountKind::Bind && m.source == *path),
            ),
            Source::Folder { name } => (format!("./{name}"), false),
            Source::File { name, .. } => (
                format!("./{name}"),
                running.is_some_and(|m| {
                    m.kind == RunningMountKind::Bind
                        && m.source
                            .strip_suffix(name.as_str())
                            .is_some_and(|folder| folder.ends_with('/'))
                }),
            ),
            Source::Content { key, .. } => (
                key.clone(),
                running.is_some_and(|m| m.kind == RunningMountKind::Bind),
            ),
        };
        if matches!(mount.source, Source::File { .. } | Source::Content { .. })
            && let Some(running) = running.filter(|m| m.kind == RunningMountKind::Bind)
        {
            found.files.push(RunningFile {
                service: service.name.clone(),
                wanted: mount.source.clone(),
                source: running.source.clone(),
                target: mount.target.clone(),
                line: mount.line,
            });
        }
        if same && running.is_some_and(|m| m.read_only == mount.read_only) {
            continue;
        }
        found.add(
            "volumes",
            Some(&mount.target),
            Some(format!("{wanted}{}", mode(mount.read_only))),
            running.map(|m| format!("{}{}", m.source, mode(m.read_only))),
            mount.line,
        );
    }
    for tmpfs in &service.tmpfs {
        seen.insert(&tmpfs.target);
        let running = container.mounts.iter().find(|m| m.target == tmpfs.target);
        if running.is_none_or(|m| m.kind != RunningMountKind::Tmpfs) {
            found.add(
                "tmpfs",
                Some(&tmpfs.target),
                Some("tmpfs".to_owned()),
                running.map(|m| m.source.clone()),
                tmpfs.line,
            );
        }
    }
    let line = found.line("volumes");
    for mount in &container.mounts {
        if !seen.contains(mount.target.as_str()) {
            found.add(
                "volumes",
                Some(&mount.target),
                None,
                Some(format!("{}{}", mount.source, mode(mount.read_only))),
                line,
            );
        }
    }
}

fn variables(found: &mut Found<'_>, container: &Running) {
    let service = found.service;
    let mut add = |kind, name: &str, line| {
        found.out.push(Difference {
            kind,
            service: service.name.clone(),
            field: "environment",
            name: Some(shown(name)),
            file: None,
            running: None,
            line,
        });
    };
    for variable in &service.variables {
        let running = container.variables.iter().find(|v| v.name == variable.name);
        match running {
            None => add(DifferenceKind::OnlyInFile, &variable.name, variable.line),
            Some(running) if running.value.expose() != variable.value.expose() => {
                add(DifferenceKind::Changed, &variable.name, variable.line);
            }
            Some(_) => {}
        }
    }
    let fields = ["environment", "env_file"];
    let line = fields.iter().find_map(|field| service.lines.get(field));
    let line = line.copied().unwrap_or(service.line);
    for running in &container.variables {
        if !service.variables.iter().any(|v| v.name == running.name) {
            add(DifferenceKind::OnlyRunning, &running.name, line);
        }
    }
}
