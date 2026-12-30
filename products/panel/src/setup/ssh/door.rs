use std::io::{self, BufRead, BufReader, Read};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use keel::setup::{Fault, Refresh, Service, Setup};

use super::{DROP_IN, FOR_A_CHANGE, FOR_A_QUESTION, SSH, SYSTEMCTL, config};

pub(super) const SOCKET: &str = "ssh.socket";
const SS: &str = "ss";
const OF_SSHD: &str = "(\"sshd\",";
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
    addresses: Vec<SocketAddr>,
}

impl Door {
    pub(super) fn find(setup: &Setup<'_>) -> Result<Self, Fault> {
        is_started_plainly(setup)?;
        let mut door = Self {
            refresh: Refresh::Reload,
            addresses: Vec::new(),
        };
        if is_active(setup, SOCKET)? {
            door.refresh = Refresh::Stop;
            door.addresses = addresses(property(setup, SOCKET, "Listen")?.lines());
            door.is_known(SOCKET)?;
            if !is_active(setup, SSH.unit)? {
                door.answers(setup)?;
            }
        } else if !is_active(setup, SSH.unit)? {
            if listening(setup)?.iter().any(|line| line.contains(OF_SSHD)) {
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
        if self.refresh != Refresh::Stop {
            let lines = answer.lines();
            self.addresses =
                addresses(lines.filter_map(|line| line.strip_prefix("listenaddress ")));
        }
        self.is_known(config::CONFIG)?;
        if self.refresh == Refresh::Restart {
            return Ok(());
        }
        self.answers(setup).map_err(|fault| {
            Fault::refused(
                "ssh_silent",
                format!(
                    "{fault}, though it runs, so the setup could not tell whether it still lets anybody in afterwards; see that sshd listens where its files say and run the setup again"
                ),
            )
        })
    }

    pub(super) fn reread(&self, setup: &mut Setup<'_>) -> Result<(), Fault> {
        let service = Service {
            refresh: self.refresh,
            ..SSH
        };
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
        let until = Instant::now() + FOR_AN_ANSWER;
        loop {
            let mut why = String::new();
            for address in &self.addresses {
                match greeted(address) {
                    Ok(()) if is_active(setup, SSH.unit)? => return Ok(()),
                    Ok(()) => why = format!("{address} answers and {} does not run", SSH.unit),
                    Err(error) => why = format!("{address}: {error}"),
                }
            }
            if Instant::now() >= until {
                return Err(Fault::refused(
                    "ssh_silent",
                    format!("sshd does not answer ({why})"),
                ));
            }
            thread::sleep(LOOK_EVERY);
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

fn addresses<'a>(listens: impl Iterator<Item = &'a str>) -> Vec<SocketAddr> {
    let known = listens.filter_map(|text| text.split_whitespace().next()?.parse().ok());
    known.flat_map(within_reach).collect()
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

fn unknown_to_its_unit() -> Fault {
    Fault::refused(
        "ssh_stopped",
        format!(
            "sshd runs and {unit} does not know of it, so {unit} cannot make it read its files, and a start of {unit} would fail and close SSH; keep this session open, end the sshd that ss -ltnp shows, start {unit} at once and run the setup again",
            unit = SSH.unit
        ),
    )
}

fn listening(setup: &Setup<'_>) -> Result<Vec<String>, Fault> {
    if !setup.has(SS) {
        return Ok(Vec::new());
    }
    let args = ["-H", "-l", "-t", "-n", "-p", "--cgroup"];
    let answer = setup.ask(SS, &args, FOR_A_QUESTION)?.whole()?;
    Ok(answer.out.lines().map(str::to_owned).collect())
}

fn is_left_of_a_socket(setup: &Setup<'_>) -> Result<bool, Fault> {
    let main = format!("pid={},", property(setup, SSH.unit, "MainPID")?);
    let own = format!("cgroup:{}", property(setup, SSH.unit, "ControlGroup")?);
    let is_own = |line: &str| line.split_whitespace().any(|word| word == own);
    let listens = listening(setup)?;
    let mut listens = listens.iter().filter(|line| line.contains(&main));
    Ok(listens.any(|line| !is_own(line)))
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
