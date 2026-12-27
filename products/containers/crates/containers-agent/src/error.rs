use std::io;
use std::path::PathBuf;

use keel_containers_rules::names::{FileName, Name, OperationId};

use crate::containers::Number;
use crate::files::Owner;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("a path or a name on the server is not a plain one")]
    NotPlain,
    #[error("{} does not exist", path.display())]
    Missing { path: PathBuf },
    #[error("{} is a link or is not {expected}", path.display())]
    Kind {
        path: PathBuf,
        expected: &'static str,
    },
    #[error(
        "{} belongs to the uid {uid} and has the mode {mode:04o}, so somebody else gets in; {}",
        path.display(),
        command.as_ref().map_or_else(
            || "move the folder into a directory of its own that belongs to root and has the mode 0700".to_owned(),
            |command| format!("run: {command}"),
        )
    )]
    Open {
        path: PathBuf,
        uid: u32,
        mode: u32,
        command: Option<String>,
    },
    #[error("{} is over {limit} bytes", path.display())]
    TooLarge { path: PathBuf, limit: u64 },
    #[error("{} goes through too many links", path.display())]
    Links { path: PathBuf },
    #[error("{} is not a file of the state", path.display())]
    Stray { path: PathBuf },
    #[error("{} is not understood at line {line}, column {column}", path.display())]
    Format {
        path: PathBuf,
        line: usize,
        column: usize,
    },
    #[error("{} is of the version {found}, which this release does not know", path.display())]
    Version { path: PathBuf, found: u32 },
    #[error("{} was written for another place", path.display())]
    Misplaced { path: PathBuf },
    #[error("the record {file} cannot be read, so nothing is decided without it: {reason}")]
    BrokenRecord {
        file: String,
        #[source]
        reason: Box<Error>,
    },
    #[error("{} is not a key of 32 bytes", path.display())]
    BadKey { path: PathBuf },
    #[error("another operation holds the containers of this server")]
    Busy,
    #[error("the lock was taken on another state directory")]
    OtherStore,
    #[error("{} was replaced while the state was open", path.display())]
    Replaced { path: PathBuf },
    #[error("there is no container {0} in the state")]
    UnknownContainer(Number),
    #[error("the container {other} has the same engine id or the same range of user numbers")]
    Taken { other: Number },
    #[error("the numbers of containers have run out")]
    NoNumberLeft,
    #[error("{0} containers are recorded already")]
    TooManyContainers(usize),
    #[error("one engine id stands twice in a record")]
    RepeatedId,
    #[error("there is no operation {0} in the state")]
    UnknownOperation(OperationId),
    #[error("the operation {0} was called before with other arguments")]
    OtherArguments(OperationId),
    #[error("the operation {0} is already finished")]
    Finished(OperationId),
    #[error("{0} operations are kept already and none of them can be dropped")]
    TooManyOperations(usize),
    #[error("the {0} is not in the state")]
    UnknownOwner(Owner),
    #[error("the {owner} has {most} files already")]
    TooManyFiles { owner: Owner, most: usize },
    #[error("a settings file is over {limit} bytes")]
    FileTooLarge { limit: u64 },
    #[error("the settings file {name} of the {owner} is not in its place")]
    FileMissing { owner: Owner, name: FileName },
    #[error("the settings file {name} of the {owner} is not the recorded one")]
    FileChanged { owner: Owner, name: FileName },
    #[error("the settings file {name} of the {owner} is not text")]
    FileNotText { owner: Owner, name: FileName },
    #[error("{} is not understood at line {line}", path.display())]
    Accounts { path: PathBuf, line: usize },
    #[error("the user numbers of containers {from}-{to} overlap {with}")]
    Overlap { with: String, from: u32, to: u32 },
    #[error("all {containers} ranges of user numbers in {from}-{to} are taken")]
    NoRangeLeft { from: u32, to: u32, containers: u32 },
    #[error("the user numbers of the engine cannot begin at {0}")]
    BadRemap(u32),
    #[error("there is no folder {0} in the policy")]
    UnknownFolder(Name),
    #[error("{} has {free} bytes free and {least} have to stay", path.display())]
    NoRoom {
        path: PathBuf,
        free: u64,
        least: u64,
    },
}

impl Error {
    pub(crate) fn io(path: impl Into<PathBuf>, source: impl Into<io::Error>) -> Self {
        Self::Io {
            path: path.into(),
            source: source.into(),
        }
    }
}
