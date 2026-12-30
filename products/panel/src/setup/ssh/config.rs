use std::fmt;
use std::net::IpAddr;

use keel::setup::{Fault, Setup, TempPath};

use super::DROP_IN;

pub(super) const CONFIG: &str = "/etc/ssh/sshd_config";
const FOLDER: &str = "/etc/ssh";
const DEPTH: usize = 16;
const ANYWHERE: [&str; 2] = ["192.0.2.1", "2001:db8::1"];
const HERE: [&str; 2] = ["192.0.2.2", "2001:db8::2"];
const PORT: u16 = 22;
const FILLINGS: [&str; 5] = ["1", "1.1", "1.1.1", "1::1", "1:1:1:1:1:1:1"];

#[derive(Debug)]
struct Line {
    file: String,
    number: usize,
    words: Vec<String>,
    is_within: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Connection {
    host: String,
    address: String,
    local_address: String,
    local_port: u16,
}

#[derive(Debug)]
pub(super) struct Config {
    lines: Vec<Line>,
    pub(super) connections: Vec<Connection>,
    pub(super) tells_accounts_apart: bool,
}

pub(super) struct Trial {
    path: String,
    _files: Vec<TempPath>,
}

impl Trial {
    pub(super) fn of(setup: &Setup<'_>, ours: Option<&str>) -> Result<Self, Fault> {
        let mut files = Vec::new();
        let path = copied(setup, CONFIG, ours, &mut files)?;
        Ok(Self {
            path,
            _files: files,
        })
    }

    pub(super) fn path(&self) -> &str {
        &self.path
    }
}

fn copied(
    setup: &Setup<'_>,
    file: &str,
    ours: Option<&str>,
    files: &mut Vec<TempPath>,
) -> Result<String, Fault> {
    let text = match file == DROP_IN {
        true => ours.map(str::to_owned),
        false => setup.text(file)?,
    };
    let mut copy = String::new();
    for (index, text) in text.unwrap_or_default().lines().enumerate() {
        let line = Line::of(file, index, text).filter(|line| line.words[0] == "include");
        let Some(line) = line else {
            copy.push_str(text);
            copy.push('\n');
            continue;
        };
        let mut paths = String::new();
        for pattern in &line.words[1..] {
            for file in included(setup, &line, pattern)? {
                if file != DROP_IN || ours.is_some() {
                    paths.push(' ');
                    paths.push_str(&copied(setup, &file, ours, files)?);
                }
            }
        }
        if !paths.is_empty() {
            copy.push_str(&format!("Include{paths}\n"));
        }
    }
    let trial = setup.trial(&copy)?.into_temp_path();
    let path = trial.display().to_string();
    files.push(trial);
    Ok(path)
}

impl Config {
    pub(super) fn read(setup: &Setup<'_>) -> Result<Self, Fault> {
        let mut reader = Reader {
            setup,
            lines: Vec::new(),
            reads_ours: false,
        };
        reader.read(CONFIG, false, 0)?;
        if !reader.reads_ours {
            return Err(Fault::refused(
                "no_include",
                format!(
                    "{CONFIG} does not include {FOLDER}/sshd_config.d/*.conf before its first Match, so sshd would not read the rules of keel; the setup leaves the file as it is. Put this line at its top and run the setup again: Include {FOLDER}/sshd_config.d/*.conf"
                ),
            ));
        }
        let lines = reader.lines;
        let (mut connections, mut tells_accounts_apart) = (vec![Connection::usual()], false);
        for line in lines.iter().filter(|line| line.words[0] == "match") {
            let connection = connection_of(line, &mut tells_accounts_apart)?;
            if !connections.contains(&connection) {
                connections.push(connection);
            }
        }
        Ok(Self {
            lines,
            connections,
            tells_accounts_apart,
        })
    }

    pub(super) fn place_of(&self, keyword: &str, is_within: bool) -> String {
        let is_named = |line: &&Line| line.words[0] == keyword && (line.is_within || !is_within);
        match self.lines.iter().find(is_named) {
            Some(line) => line.to_string(),
            None => format!("{keyword} in the configuration of sshd"),
        }
    }
}

impl Line {
    fn of(file: &str, index: usize, text: &str) -> Option<Self> {
        let words = words_of(text);
        let line = Self {
            file: file.to_owned(),
            number: index + 1,
            is_within: false,
            words,
        };
        (!line.words.is_empty()).then_some(line)
    }
}

impl fmt::Display for Line {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keyword = &self.words[0];
        write!(
            formatter,
            "line {} of {} ({keyword})",
            self.number, self.file
        )
    }
}

impl Connection {
    pub(super) fn usual() -> Self {
        Self {
            host: ANYWHERE[0].to_owned(),
            address: ANYWHERE[0].to_owned(),
            local_address: HERE[0].to_owned(),
            local_port: PORT,
        }
    }

    pub(super) fn between(text: &str) -> Option<Self> {
        let mut words = text.split(' ');
        let address: IpAddr = words.next()?.parse().ok()?;
        let _: u16 = words.next()?.parse().ok()?;
        let local_address: IpAddr = words.next()?.parse().ok()?;
        Some(Self {
            host: address.to_string(),
            address: address.to_string(),
            local_address: local_address.to_string(),
            local_port: words.next()?.parse().ok()?,
        })
    }

    pub(super) fn is_from(&self, place: &str) -> Option<bool> {
        let address: IpAddr = self.address.parse().ok()?;
        let place = place.to_ascii_lowercase();
        if let Some((net, bits)) = place.split_once('/') {
            let is_plain = net.parse::<IpAddr>().is_ok() && bits.parse::<u32>().is_ok();
            return is_plain.then(|| lies_in(address, net, bits));
        }
        if let Ok(other) = place.parse::<IpAddr>() {
            return Some(other == address);
        }
        let has_letters = place.contains(':');
        let is_of_an_address = |byte: u8| {
            byte.is_ascii_digit()
                || b"*?.:".contains(&byte)
                || (has_letters && byte.is_ascii_hexdigit())
        };
        let is_met = fits(place.as_bytes(), self.address.as_bytes());
        (is_met || place.bytes().all(is_of_an_address)).then_some(is_met)
    }

    pub(super) fn of(&self, user: &str) -> String {
        format!(
            "user={user},host={},addr={},laddr={},lport={}",
            self.host, self.address, self.local_address, self.local_port
        )
    }
}

struct Reader<'a, 's> {
    setup: &'a Setup<'s>,
    lines: Vec<Line>,
    reads_ours: bool,
}

impl Reader<'_, '_> {
    fn read(&mut self, file: &str, is_conditional: bool, depth: usize) -> Result<(), Fault> {
        let text = self.setup.text(file)?.unwrap_or_default();
        let mut is_within = is_conditional;
        for (index, line) in text.lines().enumerate() {
            let Some(mut line) = Line::of(file, index, line) else {
                continue;
            };
            if line.words[0] == "match" {
                let is_for_all = line.words.len() == 2 && line.words[1].eq_ignore_ascii_case("all");
                is_within = is_conditional || !is_for_all;
            }
            line.is_within = is_within;
            let mut files = Vec::new();
            if line.words[0] == "include" {
                for pattern in &line.words[1..] {
                    files.extend(included(self.setup, &line, pattern)?);
                }
            }
            self.lines.push(line);
            for file in files {
                if file == DROP_IN {
                    self.reads_ours |= !is_within;
                    continue;
                }
                if depth == DEPTH {
                    return Err(Fault::refused(
                        "sshd_check",
                        format!("{file} includes other files of sshd too deep"),
                    ));
                }
                self.read(&file, is_within, depth + 1)?;
            }
        }
        Ok(())
    }
}

fn included(setup: &Setup<'_>, line: &Line, pattern: &str) -> Result<Vec<String>, Fault> {
    let pattern = match pattern.starts_with('/') {
        true => pattern.to_owned(),
        false => format!("{FOLDER}/{pattern}"),
    };
    let (folder, name) = pattern.rsplit_once('/').unwrap_or_default();
    let is_pattern = |text: &str| text.contains(['*', '?', '[', '\\']);
    if is_pattern(folder) || name.contains(['[', '\\']) || pattern.contains("/~") {
        return Err(Fault::refused(
            "sshd_unread",
            format!(
                "the setup cannot tell which files {line} stands for; name them there with * and ? in the name of the file alone and run the setup again"
            ),
        ));
    }
    let mut names = match is_pattern(name) {
        true => setup.names(folder)?,
        false if setup.look(&pattern)?.is_some() => vec![name.to_owned()],
        false => Vec::new(),
    };
    let (our_folder, our_name) = DROP_IN.rsplit_once('/').unwrap_or_default();
    if folder == our_folder && !names.iter().any(|name| name == our_name) {
        names.push(our_name.to_owned());
        names.sort_unstable();
    }
    let is_named = |file: &&String| {
        let is_hidden = file.starts_with('.') && !name.starts_with('.');
        !is_hidden && fits(name.as_bytes(), file.as_bytes())
    };
    let files = names.iter().filter(is_named);
    Ok(files.map(|file| format!("{folder}/{file}")).collect())
}

fn connection_of(line: &Line, tells_accounts_apart: &mut bool) -> Result<Connection, Fault> {
    let unknown = || {
        Fault::refused(
            "sshd_unread",
            format!(
                "the setup cannot check what {line} does to the administrators of this server, so it changes nothing; take the line out or word it otherwise and run the setup again"
            ),
        )
    };
    let mut connection = Connection::usual();
    let mut words = line.words[1..].iter();
    while let Some(word) = words.next() {
        let (name, value) = match word.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (word.as_str(), None),
        };
        let name = name.to_ascii_lowercase();
        if matches!(name.as_str(), "all" | "invalid-user") {
            continue;
        }
        let value = value.or_else(|| words.next().map(String::as_str));
        let value = value.ok_or_else(unknown)?;
        match name.as_str() {
            "user" | "group" => *tells_accounts_apart = true,
            "version" => {}
            "host" => connection.host = sample(value, &ANYWHERE, false).ok_or_else(unknown)?,
            "address" => connection.address = sample(value, &ANYWHERE, true).ok_or_else(unknown)?,
            "localaddress" => {
                connection.local_address = sample(value, &HERE, true).ok_or_else(unknown)?;
            }
            "localport" => connection.local_port = value.parse().map_err(|_| unknown())?,
            _ => return Err(unknown()),
        }
    }
    Ok(connection)
}

fn sample(list: &str, usual: &[&str], is_address: bool) -> Option<String> {
    let list = list.to_ascii_lowercase();
    let wanted = list.split(',').filter(|pattern| !pattern.starts_with('!'));
    let made = wanted.flat_map(|pattern| {
        let pattern = pattern.split_once('/').map_or(pattern, |(net, _)| net);
        FILLINGS.map(|filling| pattern.replace('*', filling).replace('?', "1"))
    });
    let usual = usual.iter().map(|address| (*address).to_owned());
    usual
        .chain(made)
        .find(|sample| admits(&list, sample, is_address))
}

fn admits(list: &str, sample: &str, is_address: bool) -> bool {
    let address = sample.parse::<IpAddr>().ok();
    if is_address && address.is_none() {
        return false;
    }
    let is_met = |pattern: &str| match (address, pattern.split_once('/')) {
        (Some(address), Some((net, bits))) if is_address => lies_in(address, net, bits),
        _ => fits(pattern.as_bytes(), sample.as_bytes()),
    };
    let mut patterns = list.split(',');
    let is_shut = patterns.any(|pattern| pattern.strip_prefix('!').is_some_and(is_met));
    let mut patterns = list.split(',').filter(|pattern| !pattern.starts_with('!'));
    !is_shut && patterns.any(is_met)
}

fn lies_in(address: IpAddr, net: &str, bits: &str) -> bool {
    let (Ok(net), Ok(bits)) = (net.parse::<IpAddr>(), bits.parse::<u32>()) else {
        return false;
    };
    let (differ, width) = match (address, net) {
        (IpAddr::V4(address), IpAddr::V4(net)) => {
            (u128::from(u32::from(address) ^ u32::from(net)), 32)
        }
        (IpAddr::V6(address), IpAddr::V6(net)) => (u128::from(address) ^ u128::from(net), 128),
        _ => return false,
    };
    bits <= width && differ.checked_shr(width - bits).unwrap_or(0) == 0
}

pub(super) fn fits(pattern: &[u8], text: &[u8]) -> bool {
    match (pattern, text) {
        ([], []) => true,
        ([b'*', rest @ ..], _) => {
            fits(rest, text) || matches!(text, [_, after @ ..] if fits(pattern, after))
        }
        ([b'?', rest @ ..], [_, after @ ..]) => fits(rest, after),
        ([wanted, rest @ ..], [found, after @ ..]) => wanted == found && fits(rest, after),
        _ => false,
    }
}

fn words_of(line: &str) -> Vec<String> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return Vec::new();
    }
    let is_end = |c: char| c.is_whitespace() || c == '=';
    let end = line.find(is_end).unwrap_or(line.len());
    let mut words = vec![line[..end].trim_matches('"').to_ascii_lowercase()];
    let rest = line[end..].trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest);
    let (mut word, mut quote) = (None::<String>, None);
    for c in rest.chars() {
        match (quote, c) {
            (Some(opened), c) if c == opened => quote = None,
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (None, '#') if word.is_none() => break,
            (_, c) => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}
