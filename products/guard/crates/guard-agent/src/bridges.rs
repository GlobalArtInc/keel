use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

use crate::routes::Hop;
use crate::system::Bridges;

const NETWORK: &str = "sys/class/net";
const LOWER: &str = "lower_";
const DEEPEST: usize = 8;
const CARRIED: [&str; 2] = ["DEVTYPE=vxlan", "DEVTYPE=geneve"];

pub(crate) fn bridges(base: &Path, hops: &[Hop]) -> Result<Bridges, String> {
    let ways_out: BTreeSet<&str> = hops
        .iter()
        .filter(|hop| hop.network.prefix_len() == 0)
        .map(|hop| hop.interface.as_str())
        .collect();
    let mut bridges = Bridges::default();
    for name in names(&base.join(NETWORK))? {
        let place = base.join(NETWORK).join(&name);
        if !place.join("bridge").exists() {
            continue;
        }
        let mut leads_out = ways_out.contains(name.as_str());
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

pub(crate) fn is_card(base: &Path, name: &str) -> Result<bool, String> {
    is_card_within(base, name, DEEPEST)
}

fn is_card_within(base: &Path, name: &str, depth: usize) -> Result<bool, String> {
    let place = base.join(NETWORK).join(name);
    if depth == 0 || !place.exists() {
        return Ok(false);
    }
    if place.join("device").exists() || place.join("bonding").exists() {
        return Ok(true);
    }
    let about = place.join("uevent");
    let about = match fs::read_to_string(&about) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("{}: {error}", about.display())),
    };
    if about.lines().any(|line| CARRIED.contains(&line)) {
        return Ok(false);
    }
    for entry in names(&place)? {
        if let Some(lower) = entry.strip_prefix(LOWER)
            && is_card_within(base, lower, depth - 1)?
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
