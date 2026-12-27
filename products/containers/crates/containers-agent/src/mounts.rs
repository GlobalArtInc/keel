use std::collections::BTreeSet;

use keel_containers_rules::names::{ContainerPath, Folder};
use keel_containers_rules::spec::Spec;
use keel_containers_rules::taint::HostPath;
use serde::Serialize;
use serde_json::Value;

use crate::check::{LOCAL_TIME, folder_of};
use crate::refused::Refused;
use crate::server::Server;

const VOLUME: &str = "volume";
const BIND: &str = "bind";
const TMPFS: &str = "tmpfs";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MountView {
    pub kind: String,
    pub source: String,
    pub folder: Option<Folder>,
    pub path: String,
    pub read_only: bool,
}

impl Server {
    pub(crate) fn mounts(&self, inspect: &Value) -> Vec<MountView> {
        let mounts = inspect.get("Mounts").and_then(Value::as_array);
        mounts
            .into_iter()
            .flatten()
            .map(|mount| {
                let field = |name: &str| mount.get(name).and_then(Value::as_str);
                let kind = field("Type").unwrap_or_default();
                let source = field(if kind == VOLUME { "Name" } else { "Source" });
                let source = source.unwrap_or_default();
                MountView {
                    kind: kind.to_owned(),
                    source: source.to_owned(),
                    folder: match kind {
                        BIND => folder_of(&self.policy, source),
                        _ => None,
                    },
                    path: field("Destination").unwrap_or_default().to_owned(),
                    read_only: mount.get("RW").and_then(Value::as_bool) == Some(false),
                }
            })
            .collect()
    }

    pub(crate) fn nothing_is_left_behind(
        &self,
        inspect: &Value,
        spec: &Spec,
    ) -> Result<(), Refused> {
        let mut mounts = self.mounts(inspect).into_iter();
        match mounts.find(|mount| !self.is_described(mount, spec)) {
            Some(mount) => Err(Refused::new("containers.failed.mount_left")
                .with("path", mount.path)
                .with("source", mount.source)),
            None => Ok(()),
        }
    }

    fn is_described(&self, mount: &MountView, spec: &Spec) -> bool {
        let place = HostPath::parse(&mount.path);
        let is_there =
            |target: &ContainerPath| place.is_some() && HostPath::parse(target.as_str()) == place;
        match mount.kind.as_str() {
            TMPFS => true,
            VOLUME => spec
                .volumes
                .iter()
                .any(|volume| volume.name.as_str() == mount.source && is_there(&volume.target)),
            BIND if LOCAL_TIME.contains(&mount.source.as_str()) => true,
            BIND => {
                let source = HostPath::parse(&mount.source);
                spec.folders.iter().any(|folder| {
                    let named = self.policy.folder(&folder.source);
                    let named = named.and_then(|path| HostPath::parse(&path));
                    named.is_some() && named == source && is_there(&folder.target)
                })
            }
            _ => false,
        }
    }
}

pub(crate) fn volumes_of(mounts: &[MountView]) -> BTreeSet<String> {
    let volumes = mounts.iter().filter(|mount| mount.kind == VOLUME);
    volumes.map(|mount| mount.source.clone()).collect()
}
