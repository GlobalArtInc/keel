use std::ffi::CStr;
use std::fs::File;
use std::io;

use keel::prelude::*;
use rustix::fs::{AtFlags, Dir, FileType};
use rustix::io::Errno;

use super::trash::owner;
use super::{Storage, TRASH, failed, in_the_way, mark};
use crate::files::{MACHINES, folder, number, of_the_note, top};
use crate::policy::NodePolicy;

const LEVELS: usize = 4;

pub(crate) struct Left {
    pub(crate) owner: String,
    pub(crate) has_files: io::Result<bool>,
}

impl Storage {
    pub(crate) fn is_new(policy: &NodePolicy, name: &str) -> Result<bool, AgentOpError> {
        let Some(top) = top(policy.storage(name)?).map_err(|error| failed(&error))? else {
            return Ok(true);
        };
        if mark(&top)?.is_some() {
            return Ok(false);
        }
        let found = in_the_way(&top).map_err(|error| failed(&error))?;
        Ok(found.is_empty())
    }

    pub(crate) fn left_of_machines(&self) -> io::Result<Vec<Left>> {
        self.left(MACHINES)
    }

    pub(crate) fn left_in_the_trash(&self) -> io::Result<Vec<Left>> {
        self.left(TRASH)
    }

    fn left(&self, place: &str) -> io::Result<Vec<Left>> {
        let Some(place) = folder(&self.top, place)? else {
            return Ok(Vec::new());
        };
        let mut left = Vec::new();
        for entry in Dir::read_from(&place)? {
            let entry = entry?;
            let name = entry.file_name();
            if !is_a_dot(name) {
                left.push(Left {
                    owner: called(&name.to_string_lossy()),
                    has_files: has_files(&place, name, LEVELS),
                });
            }
        }
        Ok(left)
    }
}

fn called(name: &str) -> String {
    let owner = owner(name);
    match number(owner) {
        Some(machine) => machine.to_string(),
        None => format!("{name:?}"),
    }
}

fn has_files(at: &File, name: &CStr, below: usize) -> io::Result<bool> {
    let found = match rustix::fs::statat(at, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(found) => found,
        Err(Errno::NOENT) => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if FileType::from_raw_mode(found.st_mode) != FileType::Directory || below == 0 {
        return Ok(true);
    }
    let Some(dir) = folder(at, name)? else {
        return Ok(false);
    };
    for entry in Dir::read_from(&dir)? {
        let entry = entry?;
        let inner = entry.file_name();
        let is_the_note = below == LEVELS && inner.to_str().is_ok_and(of_the_note);
        if !is_a_dot(inner) && !is_the_note && has_files(&dir, inner, below - 1)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_a_dot(name: &CStr) -> bool {
    matches!(name.to_bytes(), b"." | b"..")
}
