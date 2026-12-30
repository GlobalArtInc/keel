use std::collections::BTreeSet;
use std::io::{self, BufRead, BufReader, Read};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

use keel::setup::{Fault, Refresh, Service, Setup};

use super::{DROP_IN, FOR_A_CHANGE, FOR_A_QUESTION, SSH, SYSTEMCTL, config};

pub(super) const SOCKET: &str = "ssh.socket";
const SS: &str = "ss";
const OF_SSHD: &str = "(\"sshd\",";
const OF_SYSTEMD: &str = "pid=1,";
const ALONE: &str = "process";
const GREETING: &[u8] = b"SSH-";
const LONGEST: u64 = 255;
const UNTIL_SETTLED: Duration = Duration::from_millis(500);
const LOOK_EVERY: Duration = Duration::from_secs(1);
const FOR_A_CONNECTION: Duration = Duration::from_secs(2);
const FOR_AN_ANSWER: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });

#[derive(Debug)]
pub(super) struct Door {
    refresh: Refresh,
    addresses: BTreeSet<SocketAddr>,
}

#[derive(Debug)]
struct Listeners {
    ours: Vec<String>,
    others: Vec<String>,
}

impl Door {
    pub(super) fn find(setup: &Setup<'_>) -> Result<Self, Fault> {
        is_started_plainly(setup)?;
        let mut door = Self {
            refresh: Refresh::Reload,
            addresses: BTreeSet::new(),
        };
        if is_active(setup, SOCKET)? {
            door.refresh = Refresh::Stop;
            door.addresses = addresses(property(setup, SOCKET, "Listen")?.lines());
            door.is_known(SOCKET)?;
            if !is_active(setup, SSH.unit)? {
                answering(setup, &door.addresses)?;
            }
        } else if !is_active(setup, SSH.unit)? {
            let mut listens = listening(setup)?.into_iter().flatten();
            if listens.any(|line| line.contains(OF_SSHD)) {
                return Err(unknown_to_its_unit());
            }
            return Err(Fault::refused(
                "ssh_stopped",
                format!(
                    "{unit} does not run, and sshd checks its files only while it does; start {unit} and run the setup again",
                    unit = SSH.unit
                ),
            ));
        } else if is_left_of_a_socket(setup)? {
            door.refresh = Refresh::Restart;
        }
        if door.refresh != Refresh::Reload {
            ends_alone(setup)?;
        }
        Ok(door)
    }

    pub(super) fn listens(&mut self, setup: &Setup<'_>, answer: &str) -> Result<(), Fault> {
        let named = answer.lines();
        let named = named.filter_map(|line| line.strip_prefix("listenaddress "));
        let named: Vec<&str> = named.collect();
        let listeners = Listeners::read(setup)?;
        match &listeners {
            Some(listeners) => listeners.are_kept(self.refresh, &named)?,
            None if self.refresh == Refresh::Restart => return Err(unseen()),
            None => {}
        }
        if self.refresh != Refresh::Stop {
            self.addresses = match &listeners {
                Some(listeners) => addresses(listeners.ours.iter().map(|line| address_in(line))),
                None => addresses(named.into_iter()),
            };
        }
        self.is_known(config::CONFIG)?;
        self.addresses = answering(setup, &self.addresses).map_err(|fault| {
            Fault::refused(
                "ssh_silent",
                format!(
                    "{fault}, though it runs, so the setup could not tell whether it still lets anybody in afterwards; see that sshd listens where its files say and run the setup again"
                ),
            )
        })?;
        Ok(())
    }

    pub(super) fn reread(&self, setup: &mut Setup<'_>) -> Result<(), Fault> {
        let service = Service {
            refresh: self.refresh,
            ..SSH
        };
        if setup.is_stale(&service)? {
            setup.say("note: sshd reads all of its files again, so what somebody has changed there since it read them last takes effect too");
        }
        let turned = setup.refresh_with(&service, |setup| self.answers_again(setup));
        let Err(fault) = turned else {
            return Ok(());
        };
        if setup.is_check() {
            return Err(fault);
        }
        let removed = setup.file(DROP_IN);
        let removed = removed.and_then(|found| setup.withdraw(&found, &SSH));
        let end = match self.open_again(setup) {
            Ok(()) => {
                setup.caught_up(&SSH)?;
                "sshd runs without them now and answers".to_owned()
            }
            Err(other) => format!(
                "{unit} does not work without them either: {other}. Keep this session open until it does; journalctl -u {unit} says why",
                unit = SSH.unit
            ),
        };
        let taken = match removed {
            Ok(()) => format!("the rules of keel are taken out of {DROP_IN}"),
            Err(other) => format!("the rules of keel are not taken out of {DROP_IN}: {other}"),
        };
        Err(Fault::refused(
            "ssh_silent",
            format!(
                "{} has not read its files again: {fault}. So {taken}. {end}",
                SSH.unit
            ),
        ))
    }

    fn open_again(&self, setup: &Setup<'_>) -> Result<(), Fault> {
        let unit = SSH.unit;
        let calls = match self.refresh {
            Refresh::Stop => vec![
                vec!["stop", unit],
                vec!["reset-failed", unit, SOCKET],
                vec!["restart", SOCKET],
            ],
            _ if is_active(setup, unit)? => vec![vec!["reload", unit]],
            _ if self
                .addresses
                .iter()
                .any(|address| greeted(address).is_ok()) =>
            {
                return Err(unknown_to_its_unit());
            }
            _ => vec![vec!["reset-failed", unit], vec!["start", unit]],
        };
        let mut turned = Ok(());
        for call in &calls {
            turned = turned.and(setup.done(SYSTEMCTL, call, FOR_A_CHANGE));
        }
        let answered = self.answers_again(setup);
        turned.and(answered)
    }

    fn answers_again(&self, setup: &Setup<'_>) -> Result<(), Fault> {
        thread::sleep(UNTIL_SETTLED);
        self.answers(setup)
    }

    fn answers(&self, setup: &Setup<'_>) -> Result<(), Fault> {
        let (_, silent) = heard(setup, &self.addresses, |_| true)?;
        match silent.is_empty() {
            true => Ok(()),
            false => Err(no_answer(&silent)),
        }
    }

    fn is_known(&self, place: &str) -> Result<(), Fault> {
        match self.addresses.is_empty() {
            false => Ok(()),
            true => Err(Fault::refused(
                "ssh_silent",
                format!(
                    "{place} names no address where the setup could ask whether sshd still answers, so the setup does not make it read its files again; name an address with a port there and run the setup again"
                ),
            )),
        }
    }
}

impl Listeners {
    fn read(setup: &Setup<'_>) -> Result<Option<Self>, Fault> {
        let Some(lines) = listening(setup)? else {
            return Ok(None);
        };
        let main = format!("pid={},", property(setup, SSH.unit, "MainPID")?);
        let (ours, others) = lines.into_iter().partition(|line| line.contains(&main));
        Ok(Some(Self { ours, others }))
    }

    fn are_kept(&self, refresh: Refresh, named: &[&str]) -> Result<(), Fault> {
        let refused = |detail: String| Err(Fault::refused("ssh_ports", detail));
        let unit = SSH.unit;
        if self.ours.is_empty() {
            return Err(unseen());
        }
        let verb = match refresh {
            Refresh::Reload => "reload",
            Refresh::Restart => "restart",
            Refresh::Stop => {
                let mut ours = self.ours.iter();
                let Some(line) = ours.find(|line| !line.contains(OF_SYSTEMD)) else {
                    return Ok(());
                };
                return refused(format!(
                    "sshd listens on {} and {SOCKET} does not, so nobody could log in there after systemctl stop {unit}, by which the setup makes sshd read its files again. Name the address in {SOCKET} if somebody needs it, run systemctl stop {unit} yourself with another way in open and run the setup again",
                    address_in(line)
                ));
            }
        };
        let (mut opened, mut shut) = (Vec::new(), Vec::new());
        for text in named {
            match self.place_for(text) {
                Ok(address) => opened.extend(address),
                Err(why) => shut.push(why),
            }
        }
        let stays = |address: &SocketAddr| opened.iter().any(|opened| covers(opened, address));
        let is_lost = |text: &&str| !addresses_of(text).is_some_and(|held| held.iter().all(stays));
        let lost = self.ours.iter().map(|line| address_in(line)).find(is_lost);
        if !shut.is_empty() && (lost.is_some() || refresh == Refresh::Restart) {
            shut.extend(lost.map(|lost| {
                format!("{lost}, where it listens now, is not among those it could open")
            }));
            return refused(format!(
                "sshd might not open its addresses again after systemctl {verb} {unit}, by which the setup makes it read its files: {}. Do not run that yourself; put the addresses in {} right, or take away what stands in the way, and run the setup again",
                shut.join("; "),
                config::CONFIG
            ));
        }
        match lost {
            None => Ok(()),
            Some(lost) => refused(format!(
                "sshd listens on {lost} now and its files name {}, so nobody could log in at {lost} after systemctl {verb} {unit}, by which the setup makes sshd read them again. Name every address that is in use in {} with Port or ListenAddress, or, when nobody needs {lost}, run systemctl {verb} {unit} yourself with another way in open; then run the setup again",
                match named.is_empty() {
                    true => "no address".to_owned(),
                    false => named.join(", "),
                },
                config::CONFIG
            )),
        }
    }

    fn place_for(&self, text: &str) -> Result<Option<SocketAddr>, String> {
        let address: SocketAddr = text
            .parse()
            .map_err(|_| format!("the setup cannot tell whether {text} is free on this server"))?;
        let mut others = self.others.iter();
        if let Some(line) = others.find(|line| is_in_the_way(line, &address)) {
            return Err(match line.split('"').nth(1) {
                Some(holder) => format!("{text} is held by {holder:?}"),
                None => format!("{text} is held by another program"),
            });
        }
        match UdpSocket::bind((address.ip(), 0)) {
            Ok(_) => Ok(Some(address)),
            Err(_) if address.ip().is_unspecified() => Ok(None),
            Err(error) => Err(format!("{text} is not an address of this server ({error})")),
        }
    }
}

fn answering(
    setup: &Setup<'_>,
    addresses: &BTreeSet<SocketAddr>,
) -> Result<BTreeSet<SocketAddr>, Fault> {
    let (answered, silent) = heard(setup, addresses, may_answer_yet)?;
    match answered.is_empty() {
        false => Ok(answered),
        true => Err(no_answer(&silent)),
    }
}

fn heard(
    setup: &Setup<'_>,
    addresses: &BTreeSet<SocketAddr>,
    is_worth_waiting: fn(&io::Error) -> bool,
) -> Result<(BTreeSet<SocketAddr>, Vec<String>), Fault> {
    let until = Instant::now() + FOR_AN_ANSWER;
    let mut answered = BTreeSet::new();
    loop {
        let (mut silent, mut is_over) = (Vec::new(), true);
        for address in addresses {
            if answered.contains(address) {
                continue;
            }
            match greeted(address) {
                Ok(()) => {
                    answered.insert(*address);
                }
                Err(error) => {
                    is_over &= !is_worth_waiting(&error);
                    silent.push(format!("{address}: {error}"));
                }
            }
        }
        if !is_active(setup, SSH.unit)? {
            is_over = false;
            answered.clear();
            silent.push(format!("{} does not run", SSH.unit));
        }
        if is_over || Instant::now() >= until {
            return Ok((answered, silent));
        }
        thread::sleep(LOOK_EVERY);
    }
}

fn may_answer_yet(error: &io::Error) -> bool {
    use io::ErrorKind::{ConnectionReset, Other, TimedOut, WouldBlock};
    matches!(
        error.kind(),
        ConnectionReset | Other | TimedOut | WouldBlock
    )
}

fn no_answer(silent: &[String]) -> Fault {
    Fault::refused(
        "ssh_silent",
        format!("sshd does not answer ({})", silent.join(", ")),
    )
}

fn greeted(address: &SocketAddr) -> io::Result<()> {
    let stream = TcpStream::connect_timeout(address, FOR_A_CONNECTION)?;
    stream.set_read_timeout(Some(FOR_A_CONNECTION))?;
    let mut line = Vec::new();
    BufReader::new(stream.take(LONGEST)).read_until(b'\n', &mut line)?;
    match line.starts_with(GREETING) {
        true => Ok(()),
        false => Err(io::Error::other("no greeting of SSH")),
    }
}

fn addresses<'a>(listens: impl Iterator<Item = &'a str>) -> BTreeSet<SocketAddr> {
    let known = listens.filter_map(|text| addresses_of(text.split_whitespace().next()?));
    known.flatten().flat_map(within_reach).collect()
}

fn addresses_of(text: &str) -> Option<Vec<SocketAddr>> {
    let Some(port) = text.strip_prefix("*:") else {
        let address: SocketAddr = text.parse().ok()?;
        let ip = address.ip().to_canonical();
        return Some(vec![SocketAddr::new(ip, address.port())]);
    };
    let port = port.parse().ok()?;
    let any = |ip| SocketAddr::new(ip, port);
    Some(vec![
        any(Ipv4Addr::UNSPECIFIED.into()),
        any(Ipv6Addr::UNSPECIFIED.into()),
    ])
}

fn address_in(line: &str) -> &str {
    let mut words = line.split_whitespace();
    words.find(|word| word.contains(':')).unwrap_or(line)
}

fn covers(open: &SocketAddr, address: &SocketAddr) -> bool {
    let is_any = open.ip().is_unspecified() && open.is_ipv4() == address.is_ipv4();
    open.port() == address.port() && (is_any || open.ip() == address.ip())
}

fn is_in_the_way(line: &str, address: &SocketAddr) -> bool {
    let text = address_in(line);
    let Some(others) = addresses_of(text) else {
        return text.ends_with(&format!(":{}", address.port()));
    };
    let mut others = others.iter();
    others.any(|other| covers(other, address) || covers(address, other))
}

fn within_reach(address: SocketAddr) -> Vec<SocketAddr> {
    let here = |ip| SocketAddr::new(ip, address.port());
    match address {
        _ if !address.ip().is_unspecified() => vec![address],
        SocketAddr::V4(_) => vec![here(Ipv4Addr::LOCALHOST.into())],
        SocketAddr::V6(_) => vec![
            here(Ipv6Addr::LOCALHOST.into()),
            here(Ipv4Addr::LOCALHOST.into()),
        ],
    }
}

fn unseen() -> Fault {
    Fault::refused(
        "ssh_ports",
        format!(
            "ss does not show where sshd of {} listens, so the setup cannot tell whether it would listen there after it has read its files again; see that ss -ltnp names it and run the setup again",
            SSH.unit
        ),
    )
}

fn unknown_to_its_unit() -> Fault {
    Fault::refused(
        "ssh_stopped",
        format!(
            "sshd runs and {unit} does not know of it, so {unit} cannot make it read its files, and a start of {unit} would fail and close SSH; keep this session open, end the sshd that ss -ltnp shows, start {unit} at once and run the setup again",
            unit = SSH.unit
        ),
    )
}

fn listening(setup: &Setup<'_>) -> Result<Option<Vec<String>>, Fault> {
    if !setup.has(SS) {
        return Ok(None);
    }
    let args = ["-H", "-l", "-t", "-n", "-p", "--cgroup"];
    let answer = setup.ask(SS, &args, FOR_A_QUESTION)?.whole()?;
    Ok(Some(answer.out.lines().map(str::to_owned).collect()))
}

fn is_left_of_a_socket(setup: &Setup<'_>) -> Result<bool, Fault> {
    let own = format!("cgroup:{}", property(setup, SSH.unit, "ControlGroup")?);
    let is_own = |line: &String| line.split_whitespace().any(|word| word == own);
    let listeners = Listeners::read(setup)?;
    Ok(listeners.is_some_and(|listeners| !listeners.ours.iter().all(is_own)))
}

fn ends_alone(setup: &Setup<'_>) -> Result<(), Fault> {
    let mode = property(setup, SSH.unit, "KillMode")?;
    match mode == ALONE {
        true => Ok(()),
        false => Err(Fault::refused(
            "ssh_socket",
            format!(
                "{SOCKET} has started sshd here, and such an sshd reads its files again only when {unit} is stopped, which with KillMode={mode} would end the open sessions; set KillMode={ALONE} for {unit} and run the setup again",
                unit = SSH.unit
            ),
        )),
    }
}

fn is_started_plainly(setup: &Setup<'_>) -> Result<(), Fault> {
    let refused = |place: &str| {
        Fault::refused(
            "sshd_options",
            format!(
                "{place} may start sshd with -f or -o, so its files alone do not say how it works and the setup cannot check them; put these settings into {} and run the setup again",
                config::CONFIG
            ),
        )
    };
    let started = property(setup, SSH.unit, "ExecStart")?;
    let started = started.split_once("argv[]=").map(|(_, rest)| rest);
    let started = started.and_then(|rest| rest.split(" ;").next());
    let started = started.ok_or_else(|| refused(SSH.unit))?;
    if has_a_setting(started) {
        return Err(refused(SSH.unit));
    }
    let mut places = vec![(
        SSH.unit.to_owned(),
        property(setup, SSH.unit, "Environment")?,
    )];
    for file in property(setup, SSH.unit, "EnvironmentFiles")?.lines() {
        let file = file.rsplit_once(" (").map_or(file, |(file, _)| file);
        if file.contains(['*', '?', '[']) {
            return Err(refused(file));
        }
        let text = setup.text(file)?.unwrap_or_default();
        places.push((file.to_owned(), text.replace("\\\n", " ")));
    }
    for variable in started.split('$').skip(1) {
        let variable = variable.trim_start_matches('{');
        let is_end = |c: char| !c.is_ascii_alphanumeric() && c != '_';
        let variable = variable.split(is_end).next().unwrap_or_default();
        let given = format!("{variable}=");
        for (place, text) in &places {
            let mut lines = text.lines().filter(|line| !line.trim().starts_with('#'));
            let is_met = |line: &str| {
                let value = line.split_once(&given).map(|(_, value)| value);
                value.is_some_and(has_a_setting)
            };
            if lines.any(is_met) {
                return Err(refused(place));
            }
        }
    }
    Ok(())
}

fn has_a_setting(text: &str) -> bool {
    let mut words = text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\''));
    words.any(|word| word.starts_with('-') && word.contains(['f', 'o']))
}

pub(super) fn is_active(setup: &Setup<'_>, unit: &str) -> Result<bool, Fault> {
    let answer = setup.ask(SYSTEMCTL, &["is-active", unit], FOR_A_QUESTION)?;
    Ok(matches!(answer.out.trim(), "active" | "reloading"))
}

fn property(setup: &Setup<'_>, unit: &str, name: &str) -> Result<String, Fault> {
    let name = format!("--property={name}");
    let args = ["show", &name, "--value", unit];
    let answer = setup.ask(SYSTEMCTL, &args, FOR_A_QUESTION)?.whole()?;
    Ok(answer.out.trim().to_owned())
}
