use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use rustix::fs::{major, minor, stat};

use crate::process::{Process, environment, process, terminal};
use crate::programs::{Program, Programs};
use crate::system::Seat;

const CONNECTION: &str = "SSH_CONNECTION";
const SUDO: &str = "sudo";
const CONSOLES: [&str; 3] = ["tty", "ttyS", "hvc"];
const DEEPEST: usize = 64;

struct Step {
    pid: u32,
    process: Process,
}

pub(crate) fn seat(base: &Path, programs: &Programs, pid: u32) -> Result<Seat, String> {
    let line = ancestors(base, pid)?;
    for step in &line {
        if let Some(connection) = environment(base, step.pid, CONNECTION)? {
            return connected(&connection)
                .ok_or_else(|| format!("{CONNECTION} is not understood: {connection:?}"));
        }
    }
    console(base, programs, &line)
}

fn ancestors(base: &Path, pid: u32) -> Result<Vec<Step>, String> {
    let mut line = Vec::new();
    let mut pid = pid;
    while pid > 1 {
        if line.len() == DEEPEST {
            return Err("the process has too many ancestors".to_owned());
        }
        let process = process(base, pid)?.ok_or("an ancestor of the process is gone")?;
        let parent = process.parent;
        line.push(Step { pid, process });
        pid = parent;
    }
    Ok(line)
}

fn connected(connection: &str) -> Option<Seat> {
    let parts: Vec<&str> = connection.split(' ').collect();
    let [address, from, _, to] = parts[..] else {
        return None;
    };
    let address: IpAddr = address.split('%').next()?.parse().ok()?;
    Some(Seat::Ssh {
        peer: SocketAddr::new(address.to_canonical(), from.parse().ok()?),
        port: to.parse().ok()?,
    })
}

fn console(base: &Path, programs: &Programs, line: &[Step]) -> Result<Seat, String> {
    let session = line
        .first()
        .and_then(|step| step.process.group.rsplit('/').next())
        .and_then(|unit| unit.strip_prefix("session-")?.strip_suffix(".scope"))
        .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .ok_or("the process is in no login session")?;
    let args = [
        "show-session",
        session,
        "--property=Remote",
        "--property=TTY",
    ];
    let answer = programs.run(Program::Loginctl, &args, "")?.whole()?;
    let field = |name: &str| {
        answer
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
    };
    if field("Remote") != Some("no") {
        return Err("the login session is not known to be a local one".to_owned());
    }
    let name = field("TTY")
        .filter(|name| is_console(name))
        .ok_or("the login session is not on the console")?;
    let device = base.join("dev").join(name);
    let number = stat(&device)
        .map_err(|error| format!("{}: {error}", device.display()))?
        .st_rdev;
    if own_terminal(base, line)? == (major(number), minor(number)) {
        Ok(Seat::Console {
            terminal: name.to_owned(),
        })
    } else {
        Err("the process does not write to the console itself".to_owned())
    }
}

fn is_console(name: &str) -> bool {
    CONSOLES.iter().any(|kind| {
        name.strip_prefix(kind).is_some_and(|number| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        })
    })
}

fn own_terminal(base: &Path, line: &[Step]) -> Result<(u32, u32), String> {
    let mut steps = line.iter();
    let first = steps.next().ok_or("there is no process")?;
    let mut own = terminal(base, first.pid)?;
    for step in steps {
        let above = terminal(base, step.pid)?;
        if above == own {
            continue;
        }
        if !(step.process.is_root() && step.process.is_named(&[SUDO])) {
            break;
        }
        own = above;
    }
    Ok(parts_of(own))
}

fn parts_of(number: u32) -> (u32, u32) {
    let major = (number >> 8) & 0xfff;
    let minor = (number & 0xff) | ((number >> 12) & 0x000f_ff00);
    (major, minor)
}
