use std::collections::BTreeSet;
use std::fs::{self, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use keel::prelude::*;
use keel::setup::Setup;

use super::folder::failed;
use super::unfit;
use crate::rules::Class;

const UNITS: &str = "etc/systemd/system";
const FILE: &str = "keel.conf";
const SYSTEMCTL: &str = "systemctl";
const FOR_A_CALL: Duration = Duration::from_secs(10);

pub(super) struct Slices<'a, 's> {
    pub(super) base: &'a Path,
    pub(super) setup: &'a Setup<'s>,
}

impl Slices<'_, '_> {
    pub(super) fn is_given(&self, uid: u32, class: &Class) -> Result<bool, AgentOpError> {
        Ok(self
            .text(uid)?
            .is_some_and(|text| text == class.of_a_session()))
    }

    pub(super) fn give(&self, uid: u32, class: &Class) -> Result<(), AgentOpError> {
        if !self.is_given(uid, class)? {
            let folder = self.folder(uid);
            written(&folder, &class.of_a_session()).map_err(|error| failed(&folder, &error))?;
        }
        self.make_known(uid)
    }

    pub(super) fn take(&self, uid: u32) -> Result<(), AgentOpError> {
        if self.text(uid)?.is_none() {
            return Ok(());
        }
        let folder = self.folder(uid);
        let path = folder.join(FILE);
        fs::remove_file(&path).map_err(|error| failed(&path, &error))?;
        match fs::remove_dir(&folder) {
            Err(error) if error.kind() != io::ErrorKind::DirectoryNotEmpty => {
                return Err(failed(&folder, &error));
            }
            _ => {}
        }
        self.make_known(uid)
    }

    pub(super) fn uids(&self) -> Result<BTreeSet<u32>, AgentOpError> {
        let units = self.base.join(UNITS);
        let unread = |error: io::Error| failed(&units, &error);
        let mut uids = BTreeSet::new();
        for entry in fs::read_dir(&units).map_err(unread)? {
            let entry = entry.map_err(unread)?;
            let name = entry.file_name();
            let uid = name
                .to_str()
                .and_then(|name| name.strip_prefix("user-")?.strip_suffix(".slice.d"));
            if let Some(Ok(uid)) = uid.map(str::parse)
                && entry.path().join(FILE).exists()
            {
                uids.insert(uid);
            }
        }
        Ok(uids)
    }

    fn text(&self, uid: u32) -> Result<Option<String>, AgentOpError> {
        let path = self.folder(uid).join(FILE);
        match fs::read_to_string(&path) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(failed(&path, &error)),
        }
    }

    fn folder(&self, uid: u32) -> PathBuf {
        self.base.join(UNITS).join(format!("{}.d", slice_of(uid)))
    }

    fn make_known(&self, uid: u32) -> Result<(), AgentOpError> {
        let show = [
            "show",
            "--property=NeedDaemonReload",
            "--value",
            &slice_of(uid),
        ];
        let answer = self.setup.ask(SYSTEMCTL, &show, FOR_A_CALL);
        let answer = answer.and_then(|answer| answer.whole()).map_err(unfit)?;
        if answer.out.trim() == "no" {
            return Ok(());
        }
        let reload = self.setup.done(SYSTEMCTL, &["daemon-reload"], FOR_A_CALL);
        reload.map_err(unfit)
    }
}

fn slice_of(uid: u32) -> String {
    format!("user-{uid}.slice")
}

fn written(folder: &Path, text: &str) -> io::Result<()> {
    if !folder.is_dir() {
        fs::create_dir(folder)?;
        fs::set_permissions(folder, Permissions::from_mode(0o755))?;
    }
    let staged = folder.join(format!("{FILE}.new"));
    match fs::remove_file(&staged) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut new = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&staged)?;
    new.set_permissions(Permissions::from_mode(0o644))?;
    new.write_all(text.as_bytes())?;
    new.sync_all()?;
    fs::rename(&staged, folder.join(FILE))?;
    fs::File::open(folder)?.sync_all()
}
