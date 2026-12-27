use std::cmp::Ordering;

use semver::Version;

use super::TEXT_LIMIT;

pub(super) type Place = (Version, String);
pub(super) type Rank = (bool, Version, String);

pub(super) fn rank(version: Version, text: String) -> Rank {
    (version.pre.is_empty(), version, text)
}

pub(super) fn parse(text: &str) -> Option<Version> {
    if text.len() > TEXT_LIMIT {
        return None;
    }
    Version::parse(text.strip_prefix('v').unwrap_or(text)).ok()
}

pub fn newer(candidate: &str, installed: &str) -> bool {
    let (Some(candidate), Some(installed)) = (parse(candidate), parse(installed)) else {
        return false;
    };
    let allowed = candidate.pre.is_empty() || !installed.pre.is_empty();
    allowed && candidate.cmp_precedence(&installed) == Ordering::Greater
}
