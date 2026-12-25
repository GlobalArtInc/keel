use std::collections::HashSet;
use std::rc::Rc;

use crate::reader::{Declared, Reader};
use crate::refusal::{Place, Refusal, Why};
use crate::scalar;
use crate::stack::{Mount, Service, Source, Tmpfs};
use crate::tree::{Body, Node};

const LONG_KEYS: &[&str] = &["type", "source", "target", "read_only", "tmpfs"];
const LONG_UNSUPPORTED: &[&str] = &["bind", "volume", "consistency", "image", "cluster"];

pub(crate) fn volumes(
    reader: &mut Reader<'_>,
    declared: &Declared,
    node: &Node,
    service: &mut Service,
) {
    for item in reader.items("volumes", node) {
        let mount = if matches!(item.body, Body::Map(_)) {
            long(reader, declared, item, service)
        } else {
            short(reader, declared, item)
        };
        service.mounts.extend(mount);
    }
}

fn short(reader: &mut Reader<'_>, declared: &Declared, node: &Node) -> Option<Mount> {
    let text = reader.text("volumes", node)?;
    let parts: Vec<&str> = text.split(':').collect();
    let (source, target, options) = match parts[..] {
        [source, target] => (source, target, ""),
        [source, target, options] => (source, target, options),
        [path] if path.starts_with('/') => {
            reader.refuse_value(node.at, Why::AnonymousVolume, "volumes", &text);
            return None;
        }
        _ => {
            reader.refuse_value(node.at, Why::BadPath, "volumes", &text);
            return None;
        }
    };
    let read_only = match options {
        "" | "rw" if parts.len() == 2 || options == "rw" => false,
        "ro" => true,
        _ => {
            reader.refuse_value(node.at, Why::VolumeOption, "volumes", options);
            return None;
        }
    };
    let beside = source.starts_with(['/', '.', '~']);
    mount(
        reader,
        declared,
        node.at,
        (source, beside),
        target,
        read_only,
    )
}

fn long(
    reader: &mut Reader<'_>,
    declared: &Declared,
    node: &Node,
    service: &mut Service,
) -> Option<Mount> {
    let (mut kind, mut source, mut target) = (None, None, None);
    let mut read_only = false;
    let mut memory = None;
    let before = reader.refusals.count();
    for (key, name, value) in reader.known_entries("volumes", node, LONG_KEYS, LONG_UNSUPPORTED) {
        match key {
            "type" => kind = reader.text("type", value).map(|text| (value.at, text)),
            "source" => source = reader.text("source", value).map(|text| (value.at, text)),
            "target" => target = reader.text("target", value).map(|text| (value.at, text)),
            "read_only" => read_only = reader.boolean("read_only", value).unwrap_or(false),
            _ => memory = Some((name.at, value)),
        }
    }
    if reader.refusals.count() > before {
        return None;
    }
    let (Some((kind_at, kind)), Some((target_at, target))) = (kind, target) else {
        reader.wrong_shape(node.at, "volumes", "type, target");
        return None;
    };
    if kind == "tmpfs" {
        if let Some((at, _)) = source {
            reader.refuse_named(at, Why::UnsupportedKey, "source");
        }
        let target = container_path(reader, "volumes", target_at, &target)?;
        let (mut size, mut mode) = (None, None);
        if let Some((_, options)) = memory {
            for (key, _, value) in reader.known_entries("tmpfs", options, &["size", "mode"], &[]) {
                if key == "size" {
                    size = reader.measured("size", value, Why::BadSize, scalar::size);
                } else {
                    mode = reader.measured("mode", value, Why::BadNumber, file_mode);
                }
            }
        }
        if read_only {
            reader.refuse_value(node.at, Why::VolumeOption, "volumes", "read_only");
        }
        service.tmpfs.push(Tmpfs {
            target,
            size,
            mode,
            line: node.at.line,
        });
        return None;
    }
    if let Some((at, _)) = memory {
        reader.refuse_value(at, Why::VolumeOption, "volumes", "tmpfs");
    }
    let beside = match kind.as_str() {
        "bind" => true,
        "volume" => false,
        _ => {
            reader.refuse_value(kind_at, Why::VolumeType, "type", &kind);
            return None;
        }
    };
    let Some((source_at, source)) = source else {
        reader.refuse_value(node.at, Why::AnonymousVolume, "volumes", &target);
        return None;
    };
    mount(
        reader,
        declared,
        source_at,
        (&source, beside),
        &target,
        read_only,
    )
}

fn mount(
    reader: &mut Reader<'_>,
    declared: &Declared,
    at: Place,
    (source, beside): (&str, bool),
    target: &str,
    read_only: bool,
) -> Option<Mount> {
    let target = container_path(reader, "volumes", at, target)?;
    let source = if !beside {
        let Some(name) = declared.volumes.get(source) else {
            reader.refuse_named(at, Why::UndeclaredVolume, source);
            return None;
        };
        Source::Volume {
            key: source.to_owned(),
            name: name.clone(),
        }
    } else if source.starts_with('/') {
        let Some(path) = scalar::absolute_path(source) else {
            reader.refuse_value(at, Why::BadPath, "volumes", source);
            return None;
        };
        Source::ServerFolder { path }
    } else {
        let name = reader.beside("volumes", at, source)?;
        beside_the_file(reader, at, name, &target, read_only)?
    };
    Some(Mount {
        source,
        target,
        read_only,
        line: at.line,
    })
}

fn beside_the_file(
    reader: &mut Reader<'_>,
    at: Place,
    name: String,
    target: &str,
    read_only: bool,
) -> Option<Source> {
    let stored = reader.files.contains(name.as_str());
    let last = target.rsplit('/').next().unwrap_or_default();
    let looks_like_file = last == name && name.trim_start_matches('.').contains('.');
    if !read_only && (stored || looks_like_file) {
        reader.refuse_named(at, Why::FileWritable, &name);
        return None;
    }
    if !reader.check_name("volumes", at, &name) {
        return None;
    }
    if stored {
        return Some(Source::File {
            name,
            secret: false,
        });
    }
    if read_only {
        reader.unclear.push((at, name.clone()));
    }
    Some(Source::Folder { name })
}

pub(crate) fn settle_files(reader: &mut Reader<'_>, services: &[Service]) {
    let folders: HashSet<&str> = services
        .iter()
        .flat_map(|service| &service.mounts)
        .filter(|mount| !mount.read_only)
        .filter_map(|mount| match &mount.source {
            Source::Folder { name } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    for (at, name) in std::mem::take(&mut reader.unclear) {
        if !folders.contains(name.as_str()) {
            reader.refuse_named(at, Why::MissingFile, &name);
        }
    }
}

pub(crate) fn container_path(
    reader: &mut Reader<'_>,
    field: &'static str,
    at: Place,
    text: &str,
) -> Option<String> {
    let path = scalar::container_path(text);
    if path.is_none() {
        reader.refuse_value(at, Why::BadPath, field, text);
    }
    path
}

pub(crate) fn contents(
    reader: &mut Reader<'_>,
    declared: &Declared,
    field: &'static str,
    node: &Node,
    service: &mut Service,
) {
    let (sources, folder) = if field == "secrets" {
        (&declared.secrets, "/run/secrets/")
    } else {
        (&declared.configs, "/")
    };
    for item in reader.items(field, node) {
        let mut name = None;
        let mut target = None;
        if matches!(item.body, Body::Map(_)) {
            for (key, _, value) in
                reader.known_entries(field, item, &["source", "target"], &["uid", "gid", "mode"])
            {
                let text = reader.text(key, value).map(|text| (value.at, text));
                if key == "source" {
                    name = text;
                } else {
                    target = text;
                }
            }
            if name.is_none() {
                reader.wrong_shape(item.at, field, "source");
            }
        } else {
            name = reader.text(field, item).map(|text| (item.at, text));
        }
        let Some((at, name)) = name else { continue };
        let Some(source) = sources.get(&name) else {
            reader.refusals.push(
                Refusal::new(at, Why::UndeclaredFile)
                    .with("field", field)
                    .with("name", &name),
            );
            continue;
        };
        let (at, target) = target.unwrap_or((at, name));
        let target = if target.starts_with('/') {
            target
        } else {
            format!("{folder}{target}")
        };
        if let Some(target) = container_path(reader, field, at, &target) {
            service.mounts.push(Mount {
                source: source.clone(),
                target,
                read_only: true,
                line: at.line,
            });
        }
    }
}

pub(crate) fn tmpfs(reader: &mut Reader<'_>, node: &Node, service: &mut Service) {
    let single;
    let items: &[Rc<Node>] = match &node.body {
        Body::Scalar { .. } => {
            single = reader.text("tmpfs", node).map(|text| (node.at, text));
            &[]
        }
        _ => {
            single = None;
            reader.items("tmpfs", node)
        }
    };
    let listed: Vec<(Place, String)> = items
        .iter()
        .filter_map(|item| Some((item.at, reader.text("tmpfs", item)?)))
        .collect();
    for (at, text) in single.into_iter().chain(listed) {
        let (path, options) = text.split_once(':').unwrap_or((&text, ""));
        let Some(target) = container_path(reader, "tmpfs", at, path) else {
            continue;
        };
        let (mut size, mut mode) = (None, None);
        for option in options.split(',').filter(|_| !options.is_empty()) {
            let fits = match option.split_once('=') {
                Some(("size", text)) => {
                    size = scalar::size(text);
                    size.is_some()
                }
                Some(("mode", text)) => {
                    mode = file_mode(text);
                    mode.is_some()
                }
                _ => false,
            };
            if !fits {
                reader.refuse_value(at, Why::VolumeOption, "tmpfs", option);
            }
        }
        service.tmpfs.push(Tmpfs {
            target,
            size,
            mode,
            line: at.line,
        });
    }
}

fn file_mode(text: &str) -> Option<u32> {
    let digits = !text.is_empty() && text.len() <= 5 && text.bytes().all(|b| b.is_ascii_digit());
    digits
        .then(|| u32::from_str_radix(text, 8).ok())
        .flatten()
        .filter(|mode| *mode <= 0o7777)
}
