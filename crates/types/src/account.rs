use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentAccount {
    name: String,
    uid: Option<u32>,
    home: Option<PathBuf>,
}

impl AgentAccount {
    pub fn new(name: &str, uid: u32, home: impl Into<PathBuf>) -> Self {
        Self {
            name: name.to_owned(),
            uid: Some(uid),
            home: Some(home.into()),
        }
    }

    pub fn upcoming(name: &str, uid: u32) -> Self {
        Self {
            name: name.to_owned(),
            uid: Some(uid),
            home: None,
        }
    }

    pub fn absent(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            uid: None,
            home: None,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn uid(&self) -> Option<u32> {
        self.uid
    }

    pub fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }
}
