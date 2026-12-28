use std::path::{Path, PathBuf};
use std::{fs, io};

use keel_types::Id;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::ops;
use crate::protocol::{ERROR_IO, Failure};

pub const DEFAULT_OPT: &str = "/opt/keel";
pub const DEFAULT_STATE: &str = "/var/lib/keel-agent";

const VERSION: u64 = 1;
const UPDATE: &str = "update";
const BIN: &str = "bin";
const VERSIONS: &str = "versions";
const BINARY: &str = "keel";
const CURRENT: &str = "current";
const PREVIOUS: &str = "previous";
const HOSTNAME: &str = "/proc/sys/kernel/hostname";
const OS_RELEASE: &str = "/etc/os-release";
const OS_NAME: &str = "PRETTY_NAME=";
const TEXT_LIMIT: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum NodeError {
    #[error("the file that makes this host a node of a cluster could not be read: {detail}")]
    Read { detail: String },
    #[error("{path}, the file that makes this host a node of a cluster, is not valid: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_yaml_ng::Error,
    },
    #[error(
        "{path}, the file that makes this host a node of a cluster, is of the version {version}, and this version of Keel reads the version {VERSION} alone"
    )]
    Version { path: PathBuf, version: u64 },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub version: u64,
    pub panel: String,
    pub ca: String,
    #[serde(default)]
    pub instance: Option<Id>,
    #[serde(default)]
    pub node: Option<Id>,
    #[serde(default)]
    pub release_key: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Versioned {
    version: u64,
}

impl Node {
    pub fn load(path: &Path) -> Result<Option<Self>, NodeError> {
        let read = ops::kept(path).map_err(|Failure { detail, .. }| NodeError::Read { detail })?;
        let Some(content) = read else {
            return Ok(None);
        };
        let invalid = |source| NodeError::Parse {
            path: path.to_owned(),
            source,
        };
        let Versioned { version } = serde_yaml_ng::from_slice(&content).map_err(invalid)?;
        if version != VERSION {
            return Err(NodeError::Version {
                path: path.to_owned(),
                version,
            });
        }
        serde_yaml_ng::from_slice(&content)
            .map(Some)
            .map_err(invalid)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Updates {
    pub held: Option<Value>,
    pub trial: Option<Value>,
    pub last: Option<Value>,
}

impl Updates {
    pub fn read(state: &Path) -> Self {
        let dir = state.join(UPDATE);
        Self {
            held: told(
                &dir.join("held.json"),
                &[("version", "version"), ("by", "by"), ("at", "at")],
            ),
            trial: told(
                &dir.join("trial.json"),
                &[("version", "to"), ("from", "from"), ("armedAt", "armedAt")],
            ),
            last: told(
                &dir.join("last.json"),
                &[
                    ("order", "order"),
                    ("from", "from"),
                    ("to", "to"),
                    ("outcome", "outcome"),
                    ("reason", "reason"),
                    ("at", "at"),
                ],
            ),
        }
    }
}

fn told(path: &Path, fields: &[(&str, &str)]) -> Option<Value> {
    let file = match state_file(path) {
        Ok(file) => file?,
        Err(failure) => {
            tracing::warn!(detail = %failure.detail, "a file of the updates cannot be read");
            Map::new()
        }
    };
    let shown = |value: Option<&Value>| match value {
        Some(Value::String(text)) => Value::String(plain(text)),
        Some(value @ (Value::Number(_) | Value::Bool(_))) => value.clone(),
        _ => Value::Null,
    };
    Some(
        fields
            .iter()
            .map(|(name, field)| ((*name).to_owned(), shown(file.get(*field))))
            .collect(),
    )
}

pub fn state_file(path: &Path) -> Result<Option<Map<String, Value>>, Failure> {
    ops::kept(path)?
        .map(|content| serde_json::from_slice(&content))
        .transpose()
        .map_err(|error| Failure::new(ERROR_IO, format!("{}: {error}", path.display())))
}

pub fn installed(opt: &Path, link: &str) -> Result<Option<String>, String> {
    let path = opt.join(BIN).join(link);
    let target = match fs::read_link(&path) {
        Ok(target) => target,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let versions = opt.join(VERSIONS);
    target
        .parent()
        .filter(|dir| dir.parent() == Some(versions.as_path()))
        .filter(|dir| target == dir.join(BINARY))
        .and_then(Path::file_name)
        .map(|version| Some(version.display().to_string()))
        .ok_or_else(|| format!("{} points at {}", path.display(), target.display()))
}

pub(crate) fn current(opt: &Path) -> Result<PathBuf, String> {
    let version = installed(opt, CURRENT)?
        .ok_or_else(|| format!("{} is not there", opt.join(BIN).join(CURRENT).display()))?;
    Ok(opt.join(VERSIONS).join(version).join(BINARY))
}

pub(crate) fn previous(opt: &Path) -> Option<String> {
    match installed(opt, PREVIOUS) {
        Ok(version) => version.as_deref().map(plain),
        Err(detail) => {
            tracing::warn!(%detail, "the previous version is not known");
            None
        }
    }
}

pub(crate) fn host() -> Option<String> {
    let name = fs::read_to_string(HOSTNAME).ok()?;
    Some(plain(name.trim())).filter(|name| !name.is_empty())
}

pub(crate) fn os() -> Option<String> {
    let text = fs::read_to_string(OS_RELEASE).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix(OS_NAME))
        .map(|name| plain(name.trim_matches(['"', '\''])))
        .filter(|name| !name.is_empty())
}

pub(crate) fn plain(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .take(TEXT_LIMIT)
        .collect()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use serde_json::json;

    use super::*;

    const ID: &str = "01J9Q3W6B1R8N5X2K4T7M0V9Z3";
    const ENROLLING: &str = "version: 1\npanel: panel.example.net:1501\nca: sha256:00\n";

    #[test]
    fn a_host_is_a_node_while_its_file_is_there_and_a_file_that_is_not_understood_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.yaml");
        assert_eq!(Node::load(&path).unwrap(), None);
        assert_eq!(
            Node::load(&dir.path().join("absent/node.yaml")).unwrap(),
            None
        );
        for (rest, node) in [
            (String::new(), None),
            (
                "instance: null\nnode: null\nrelease_key: null\n".to_owned(),
                None,
            ),
            (format!("instance: {ID}\nnode: {ID}\n"), Some(ID)),
        ] {
            fs::write(&path, format!("{ENROLLING}{rest}")).unwrap();
            let read = Node::load(&path).unwrap().unwrap();
            assert_eq!(read.panel, "panel.example.net:1501");
            assert_eq!(read.node.map(|node| node.to_string()).as_deref(), node);
        }
        for text in [
            String::new(),
            "version: 1\n".to_owned(),
            format!("{ENROLLING}nod: {ID}\n"),
            format!("{ENROLLING}node: node-1\n"),
            format!("{ENROLLING}node: {}\n", ID.to_lowercase()),
        ] {
            fs::write(&path, &text).unwrap();
            let refused = Node::load(&path).unwrap_err();
            assert!(
                matches!(refused, NodeError::Parse { .. }),
                "{text}: {refused}"
            );
        }
        fs::write(&path, "version: 2\npanels: [a, b]\n").unwrap();
        let refused = Node::load(&path).unwrap_err().to_string();
        assert!(
            refused.ends_with(
                "is of the version 2, and this version of Keel reads the version 1 alone"
            ),
            "{refused}"
        );
        let below = path.join("node.yaml");
        assert!(matches!(Node::load(&below), Err(NodeError::Read { .. })));
        fs::write(&path, ENROLLING).unwrap();
        for target in ["node.yaml", "gone"] {
            let link = dir.path().join("link.yaml");
            symlink(dir.path().join(target), &link).unwrap();
            let refused = Node::load(&link).unwrap_err().to_string();
            assert!(
                refused.contains("link.yaml is not a regular file"),
                "{refused}"
            );
            fs::remove_file(&link).unwrap();
        }
    }

    #[test]
    fn the_files_of_an_update_are_told_by_their_fields_and_a_broken_one_is_there_with_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Updates::read(dir.path()), Updates::default());
        let update = dir.path().join("update");
        fs::create_dir(&update).unwrap();
        let trial = json!({
            "version": 1, "order": "o", "from": "0.8.0", "to": "0.9.0", "bootId": "b", "uptime": 5,
            "armedAt": 1_800_000_000_000_i64,
        });
        fs::write(update.join("trial.json"), trial.to_string()).unwrap();
        fs::write(update.join("held.json"), "{ \"version\": ").unwrap();
        let reason = format!("the panel\nsaid {}", "a".repeat(TEXT_LIMIT));
        let last = json!({ "order": "o", "outcome": "returned", "reason": reason, "at": [1] });
        fs::write(update.join("last.json"), last.to_string()).unwrap();
        let read = Updates::read(dir.path());
        assert_eq!(
            read.trial,
            Some(json!({ "version": "0.9.0", "from": "0.8.0", "armedAt": 1_800_000_000_000_i64 }))
        );
        assert_eq!(
            read.held,
            Some(json!({ "version": null, "by": null, "at": null }))
        );
        assert_eq!(
            read.last,
            Some(json!({
                "order": "o", "from": null, "to": null, "outcome": "returned",
                "reason": format!("the panel said {}", "a".repeat(TEXT_LIMIT - 15)), "at": null,
            }))
        );
    }
}
