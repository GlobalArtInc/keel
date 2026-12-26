mod error;
mod feed;
mod json;
mod reader;
mod tags;
mod version;

#[cfg(test)]
mod tests;

use std::io::Read;

use chrono::{DateTime, Utc};

pub use error::Error;
pub use feed::{Unpacked, unpack};
pub use tags::{CONFIG_KIND, newest, of_tags};
pub use version::newer;

pub const INPUT_LIMIT: u64 = 64 * 1024 * 1024;
pub const CHART_LIMIT: usize = 2000;
pub const VERSION_LIMIT: usize = 1000;
pub const TOTAL_VERSION_LIMIT: usize = 100_000;
pub const DESCRIPTION_LIMIT: usize = 300;

const NAME_LIMIT: usize = 250;
const TEXT_LIMIT: usize = 250;
const HOME_LIMIT: usize = 500;
const KEY_LIMIT: usize = 1024;
const VALUE_LIMIT: usize = 256 * 1024;
const HELD_LIMIT: usize = 4 * 1024 * 1024;
const DEPTH_LIMIT: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Index {
    pub charts: Vec<Chart>,
    pub over_limit: LeftOut,
    pub unusable: LeftOut,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    pub charts: usize,
    pub versions: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chart {
    pub name: String,
    pub version: String,
    pub app_version: Option<String>,
    pub description: Option<String>,
    pub home: Option<String>,
    pub kube_version: Option<String>,
    pub deprecated: bool,
    pub versions: Vec<ChartVersion>,
    pub versions_cut: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartVersion {
    pub version: String,
    pub app_version: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
}

pub fn read(input: impl Read) -> Result<Index, Error> {
    reader::read(input, INPUT_LIMIT)
}
