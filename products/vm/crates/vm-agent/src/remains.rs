use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use crate::{MachineId, xml};

const PROFILES: &str = "etc/apparmor.d/libvirt";
const JOURNALS: &str = "var/log/libvirt/qemu";

pub(crate) fn remove(root: &Path, machine: MachineId) {
    let profile = format!("libvirt-{}", machine.uuid());
    let rules = format!("{profile}.files");
    let journal = format!("{}.log", xml::name(machine));
    let older = format!("{journal}.");
    let found = [
        left(&root.join(PROFILES), |name| {
            name == profile || name == rules
        }),
        left(&root.join(JOURNALS), |name| {
            name == journal || name.starts_with(&older)
        }),
    ];
    for path in found.into_iter().flatten() {
        if let Err(error) = gone(fs::remove_file(&path)) {
            tracing::warn!(machine = %machine.id(), path = %path.display(), %error, "what libvirt left of a machine stays");
        }
    }
}

fn left(folder: &Path, ours: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let listed = fs::read_dir(folder).and_then(|entries| {
        entries
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<io::Result<Vec<PathBuf>>>()
    });
    match listed {
        Ok(mut paths) => {
            paths.retain(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(&ours)
            });
            paths
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            tracing::warn!(folder = %folder.display(), %error, "what libvirt left of a machine is not known");
            Vec::new()
        }
    }
}

fn gone(removed: io::Result<()>) -> io::Result<()> {
    match removed {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;

    #[test]
    fn the_profile_and_the_journals_of_the_machine_go_and_those_of_others_stay() {
        let machine = |text: &str| MachineId::from_uuid(text).unwrap();
        let ours = machine("f47ac10b-58cc-4372-a567-0e02b2c3d479");
        let other = machine("f47ac10b-58cc-4372-a567-0e02b2c3d470");
        let root = tempfile::tempdir().unwrap();
        let of = |machine: MachineId| {
            let (uuid, name) = (machine.uuid(), xml::name(machine));
            [
                format!("{PROFILES}/libvirt-{uuid}"),
                format!("{PROFILES}/libvirt-{uuid}.files"),
                format!("{JOURNALS}/{name}.log"),
                format!("{JOURNALS}/{name}.log.0"),
                format!("{JOURNALS}/{name}.log.2.gz"),
            ]
            .map(|name| root.path().join(name))
        };
        remove(root.path(), ours);
        for folder in [PROFILES, JOURNALS] {
            fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        let near = root
            .path()
            .join(format!("{JOURNALS}/{}.logbook", xml::name(ours)));
        for path in of(ours).iter().chain(&of(other)).chain([&near]) {
            fs::write(path, "").unwrap();
        }
        remove(root.path(), ours);
        assert!(of(ours).iter().all(|path| !path.exists()));
        assert!(of(other).iter().chain([&near]).all(|path| path.exists()));
    }
}
