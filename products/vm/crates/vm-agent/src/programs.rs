use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::thread::{self, ScopedJoinHandle};
use std::time::{Duration, Instant};

use keel::prelude::*;
use rustix::process::{Pid, Signal, kill_process_group};

use crate::errors::{IO, TIMEOUT, UNAVAILABLE};

const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";
const OUTPUT_LIMIT: u64 = 64 * 1024 * 1024;
const LOOK_AGAIN: Duration = Duration::from_millis(2);
const LINE_LIMIT: usize = 256;

#[derive(Debug)]
pub(crate) struct Ended {
    pub(crate) success: bool,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: String,
}

impl Ended {
    pub(crate) fn complaint(&self) -> String {
        let line = self.stderr.lines().find(|line| !line.trim().is_empty());
        line.unwrap_or("it gave no reason")
            .chars()
            .filter(|character| !character.is_control())
            .take(LINE_LIMIT)
            .collect()
    }
}

pub(crate) fn run(
    program: &str,
    args: &[&str],
    input: &str,
    limit: Duration,
) -> Result<Ended, AgentOpError> {
    let mut child = Command::new(program)
        .args(args)
        .env_clear()
        .env("PATH", PATH)
        .env("LC_ALL", "C")
        .current_dir("/")
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            ErrorKind::NotFound => {
                AgentOpError::new(UNAVAILABLE, format!("the node has no {program}"))
            }
            _ => failed(program, &error),
        })?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    thread::scope(|scope| {
        let fed = scope.spawn(move || feed(stdin, input));
        let out = scope.spawn(move || read(stdout));
        let complaints = scope.spawn(move || read(stderr));
        let status = ended(&mut child, limit);
        let fed = joined(fed);
        let (stdout, stderr) = (joined(out), joined(complaints));
        let status = status
            .map_err(|error| failed(program, &error))?
            .ok_or_else(|| {
                AgentOpError::new(
                    TIMEOUT,
                    format!("{program} did not end within {limit:?} and was killed"),
                )
            })?;
        fed.map_err(|error| failed(program, &error))?;
        Ok(Ended {
            success: status.success(),
            stdout: stdout.map_err(|error| failed(program, &error))?,
            stderr: String::from_utf8_lossy(&stderr.map_err(|error| failed(program, &error))?)
                .into_owned(),
        })
    })
}

fn ended(child: &mut Child, limit: Duration) -> io::Result<Option<ExitStatus>> {
    let begun = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if begun.elapsed() >= limit {
            kill_process_group(Pid::from_child(child), Signal::KILL)?;
            child.wait()?;
            return Ok(None);
        }
        thread::sleep(LOOK_AGAIN);
    }
}

fn feed(pipe: Option<ChildStdin>, input: &str) -> io::Result<()> {
    let Some(mut pipe) = pipe else {
        return Ok(());
    };
    match pipe.write_all(input.as_bytes()) {
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        written => written,
    }
}

fn read(pipe: Option<impl Read>) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if let Some(pipe) = pipe {
        pipe.take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes)?;
    }
    if u64::try_from(bytes.len()).is_ok_and(|length| length <= OUTPUT_LIMIT) {
        Ok(bytes)
    } else {
        Err(io::Error::other("it wrote more than is read"))
    }
}

fn joined<T>(work: ScopedJoinHandle<'_, io::Result<T>>) -> io::Result<T> {
    work.join()
        .unwrap_or_else(|_| Err(io::Error::other("a pipe was left halfway")))
}

fn failed(program: &str, error: &io::Error) -> AgentOpError {
    AgentOpError::new(IO, format!("{program}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Duration = Duration::from_secs(20);

    fn shell(script: &str, input: &str, limit: Duration) -> Result<Ended, AgentOpError> {
        run("/bin/sh", &["-c", script], input, limit)
    }

    #[test]
    fn a_program_gets_its_input_and_nothing_of_the_environment_and_its_words_come_back() {
        let ended = shell(
            "cat; echo \"${CARGO_MANIFEST_DIR:-unset}\"; echo >&2; echo 'Error: no' >&2; exit 3",
            "given ",
            LIMIT,
        )
        .unwrap();
        assert!(!ended.success);
        assert_eq!(ended.stdout, b"given unset\n");
        assert_eq!(ended.complaint(), "Error: no");
        assert!(
            shell("exit 0", &"x".repeat(1 << 20), LIMIT)
                .unwrap()
                .success
        );
    }

    #[test]
    fn a_program_that_does_not_end_is_killed_with_its_children_and_a_missing_one_is_named() {
        let begun = Instant::now();
        let late = shell("sleep 30 & sleep 30", "", Duration::from_millis(50)).unwrap_err();
        assert_eq!(late.key(), "host.error.timeout");
        assert!(begun.elapsed() < Duration::from_secs(20));
        let missing = run("/nonexistent/nft", &[], "", LIMIT).unwrap_err();
        assert_eq!(missing.key(), "host.error.unavailable");
    }
}
