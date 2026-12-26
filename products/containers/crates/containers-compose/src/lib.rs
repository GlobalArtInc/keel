mod diff;
mod edit;
mod env;
mod image;
mod mounts;
mod order;
mod ports;
mod reader;
mod refusal;
mod running;
mod scalar;
mod service;
mod stack;
mod substitute;
mod tree;
mod value;
mod words;

pub use diff::{Action, Change, Reason, Thing, changes};
pub use edit::replace_image;
pub use env::read_env;
pub use image::Image;
pub use reader::{Input, Partly, StoredFile, Variable, read, read_partly};
pub use refusal::{KEYS, Place, Refusal};
pub use running::{
    Comparison, Difference, DifferenceKind, Running, RunningFile, RunningMount, RunningMountKind,
    RunningPort, RunningVariable, against_running,
};
pub use scalar::is_file_name;
pub use stack::{
    Attachment, Condition, Content, Dependency, EnvFile, EnvironmentVariable, Exposed, Health,
    Label, Mount, NOTE_KEYS, Network, NetworkMode, Note, Port, Protocol, Restart, Section, Service,
    Source, Stack, Tmpfs, Ulimit, Volume,
};
pub use value::Value;

pub const FILE_LIMIT: usize = 256 * 1024;
pub const DEPTH_LIMIT: usize = 32;
pub const SERVICE_LIMIT: usize = 64;
pub const EXPANSION_LIMIT: usize = 10_000;
pub const TEXT_LIMIT: usize = 4 * 1024 * 1024;
pub const REFUSAL_LIMIT: usize = 200;
pub const MOUNT_LIMIT: usize = 100;
pub const PORT_LIMIT: usize = 100;
pub const NETWORK_LIMIT: usize = 32;
pub const ALIAS_LIMIT: usize = 64;
pub const ENV_FILE_LIMIT: usize = 32;
pub const ITEM_LIMIT: usize = 256;
pub const VARIABLE_LIMIT: usize = 500;
pub const VALUE_LIMIT: usize = 32 * 1024;
