mod diff;
mod edit;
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
pub use image::Image;
pub use reader::{Input, Variable, read};
pub use refusal::{KEYS, Refusal};
pub use running::{
    Difference, DifferenceKind, Running, RunningMount, RunningMountKind, RunningPort,
    RunningVariable, against_running,
};
pub use stack::{
    Attachment, Condition, Dependency, EnvFile, EnvironmentVariable, Exposed, Healthcheck, Label,
    Mount, Network, NetworkMode, Port, Protocol, Restart, Service, Source, Stack, Tmpfs, Ulimit,
    Volume,
};
pub use value::Value;

pub const FILE_LIMIT: usize = 256 * 1024;
pub const DEPTH_LIMIT: usize = 32;
pub const SERVICE_LIMIT: usize = 64;
pub const EXPANSION_LIMIT: usize = 10_000;
pub const TEXT_LIMIT: usize = 4 * 1024 * 1024;
pub const REFUSAL_LIMIT: usize = 200;
pub const PORT_LIMIT: usize = 128;
pub const VARIABLE_LIMIT: usize = 256;
pub const VALUE_LIMIT: usize = 32 * 1024;
