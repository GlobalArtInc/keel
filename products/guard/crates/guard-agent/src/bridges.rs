use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

use crate::system::Bridges;

const NETWORK: &str = "sys/class/net";
const LOWER: &str = "lower_";
const DEEPEST: usize = 8;
const ZEROS: &str = "00000000000000000000000000000000";

pub(crate) fn bridges(base: &Path) -> Result<Bridges, String> {
    let ways_out = default_routes(base)?;
    let mut bridges = Bridges::default();
    for name in names(&base.join(NETWORK))? {
        let place = base.join(NETWORK).join(&name);
        if !place.join("bridge").exists() {
            continue;
        }
        let mut leads_out = ways_out.contains(&name);
        for port in names(&place.join("brif"))? {
            leads_out |= is_outside(base, &port, DEEPEST)?;
        }
        if leads_out {
            bridges.uplinks.insert(name);
        } else {
            bridges.inner.insert(name);
        }
    }
    Ok(bridges)
}

fn is_outside(base: &Path, name: &str, depth: usize) -> Result<bool, String> {
    let place = base.join(NETWORK).join(name);
    if depth == 0 || place.join("device").exists() || place.join("bonding").exists() {
        return Ok(true);
    }
    for entry in names(&place)? {
        if let Some(lower) = entry.strip_prefix(LOWER)
            && is_outside(base, lower, depth - 1)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn names(folder: &Path) -> Result<Vec<String>, String> {
    let broken = |error: io::Error| format!("{}: {error}", folder.display());
    let mut names = Vec::new();
    for entry in fs::read_dir(folder).map_err(broken)? {
        let name = entry.map_err(broken)?.file_name();
        names.push(name.to_string_lossy().into_owned());
    }
    Ok(names)
}

fn default_routes(base: &Path) -> Result<BTreeSet<String>, String> {
    let read = |name: &str, is_always_there: bool| {
        let path = base.join("proc/net").join(name);
        match fs::read_to_string(&path) {
            Ok(text) => Ok(text),
            Err(error) if error.kind() == ErrorKind::NotFound && !is_always_there => {
                Ok(String::new())
            }
            Err(error) => Err(format!("{}: {error}", path.display())),
        }
    };
    let mut routes = BTreeSet::new();
    for line in read("route", true)?.lines().skip(1) {
        let parts: Vec<&str> = line.split_ascii_whitespace().collect();
        if let [name, "00000000", _, _, _, _, _, "00000000", ..] = parts[..] {
            routes.insert(name.to_owned());
        }
    }
    for line in read("ipv6_route", false)?.lines() {
        let parts: Vec<&str> = line.split_ascii_whitespace().collect();
        if let [ZEROS, "00", .., name] = parts[..] {
            routes.insert(name.to_owned());
        }
    }
    Ok(routes)
}
