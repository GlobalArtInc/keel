use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group};

const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";
const MOST: u64 = 64 << 20;
const SHOWN: usize = 500;
const PATIENCE: Duration = Duration::from_secs(20);
const LOOK_EVERY: Duration = Duration::from_millis(5);
const LAST_WORDS: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Program {
    Nft,
    Systemctl,
    Sshd,
    Loginctl,
    Fail2banClient,
    Doveconf,
    Dpkg,
}

impl Program {
    pub(crate) fn path(self) -> &'static str {
        match self {
            Self::Nft => "usr/sbin/nft",
            Self::Systemctl => "usr/bin/systemctl",
            Self::Sshd => "usr/sbin/sshd",
            Self::Loginctl => "usr/bin/loginctl",
            Self::Fail2banClient => "usr/bin/fail2ban-client",
            Self::Doveconf => "usr/bin/doveconf",
            Self::Dpkg => "usr/bin/dpkg",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Programs {
    base: PathBuf,
}

#[derive(Debug)]
pub(crate) struct Answer {
    program: Program,
    status: ExitStatus,
    pub(crate) out: String,
    pub(crate) err: String,
}

impl Answer {
    pub(crate) fn is_success(&self) -> bool {
        self.status.success()
    }

    pub(crate) fn whole(self) -> Result<String, String> {
        if self.is_success() {
            return Ok(self.out);
        }
        let said: String = self.err.trim().chars().take(SHOWN).collect();
        Err(format!(
            "/{} ended with {}: {said}",
            self.program.path(),
            self.status
        ))
    }
}

impl Programs {
    pub(crate) fn under(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    pub(crate) fn run(
        &self,
        program: Program,
        args: &[&str],
        input: &str,
    ) -> Result<Answer, String> {
        let not_run = |error: io::Error| format!("/{}: {error}", program.path());
        let mut child = Command::new(self.base.join(program.path()))
            .args(args)
            .env_clear()
            .env("PATH", PATH)
            .env("LC_ALL", "C")
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(not_run)?;
        let input = input.to_owned();
        let fed = child
            .stdin
            .take()
            .map(|mut pipe| in_background(move || pipe.write_all(input.as_bytes())));
        let out = child
            .stdout
            .take()
            .map(|pipe| in_background(|| all_of(pipe)));
        let err = child
            .stderr
            .take()
            .map(|pipe| in_background(|| all_of(pipe)));
        let status = match ended(&mut child).map_err(not_run)? {
            Some(status) => status,
            None => {
                return Err(format!(
                    "/{} did not end in {} seconds",
                    program.path(),
                    PATIENCE.as_secs()
                ));
            }
        };
        let answer = Answer {
            program,
            status,
            out: last_words(out).map_err(not_run)?,
            err: last_words(err).map_err(not_run)?,
        };
        if answer.is_success() {
            last_words(fed).map_err(not_run)?;
        }
        Ok(answer)
    }
}

fn in_background<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Receiver<io::Result<T>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::spawn(move || {
        if sender.send(work()).is_err() {
            tracing::debug!("nobody waits for the words of a program any more");
        }
    });
    receiver
}

fn last_words<T>(receiver: Option<Receiver<io::Result<T>>>) -> io::Result<T> {
    receiver
        .ok_or_else(|| io::Error::other("the program has no pipe"))?
        .recv_timeout(LAST_WORDS)
        .map_err(|_| io::Error::other("a pipe of the program stays open after its end"))?
}

fn all_of(mut pipe: impl Read) -> io::Result<String> {
    let mut bytes = Vec::new();
    pipe.by_ref().take(MOST).read_to_end(&mut bytes)?;
    if io::copy(&mut pipe, &mut io::sink())? > 0 {
        return Err(io::Error::other(format!("it says more than {MOST} bytes")));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn ended(child: &mut Child) -> io::Result<Option<ExitStatus>> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if started.elapsed() >= PATIENCE {
            match kill_process_group(Pid::from_child(child), Signal::KILL) {
                Ok(()) | Err(Errno::SRCH) => {}
                Err(error) => return Err(error.into()),
            }
            child.wait()?;
            return Ok(None);
        }
        thread::sleep(LOOK_EVERY);
    }
}
