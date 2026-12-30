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
const KEPT: u64 = 1 << 20;
const SHOWN: usize = 500;
const LOOK_EVERY: Duration = Duration::from_millis(10);
const LAST_WORDS: Duration = Duration::from_secs(5);
const GRACE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    Nft,
    Systemctl,
    AptGet,
    DpkgQuery,
    Podman,
    ApparmorParser,
}

impl Program {
    fn path(self) -> &'static str {
        match self {
            Self::Nft => "usr/sbin/nft",
            Self::Systemctl => "usr/bin/systemctl",
            Self::AptGet => "usr/bin/apt-get",
            Self::DpkgQuery => "usr/bin/dpkg-query",
            Self::Podman => "usr/bin/podman",
            Self::ApparmorParser => "usr/sbin/apparmor_parser",
        }
    }

    fn patience(self) -> Duration {
        match self {
            Self::Nft | Self::DpkgQuery | Self::ApparmorParser => Duration::from_secs(20),
            Self::Podman => Duration::from_secs(60),
            Self::Systemctl => Duration::from_secs(5 * 60),
            Self::AptGet => Duration::from_secs(30 * 60),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Programs {
    base: PathBuf,
}

#[derive(Debug)]
pub struct Answer {
    program: Program,
    status: ExitStatus,
    pub out: String,
    pub err: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ProgramError {
    #[error("/{program} is not run: {source}")]
    NotRun {
        program: &'static str,
        source: io::Error,
    },
    #[error("/{program} did not end in {} seconds", .after.as_secs())]
    TooLong {
        program: &'static str,
        after: Duration,
    },
    #[error("/{program} ended with {status}: {message}")]
    Failed {
        program: &'static str,
        status: ExitStatus,
        message: String,
    },
}

impl From<ProgramError> for String {
    fn from(error: ProgramError) -> Self {
        error.to_string()
    }
}

impl Answer {
    pub fn is_success(&self) -> bool {
        self.status.success()
    }

    pub fn whole(self) -> Result<Self, ProgramError> {
        if self.is_success() {
            return Ok(self);
        }
        let said = match self.err.trim() {
            "" => self.out.trim(),
            said => said,
        };
        let skipped = said.chars().count().saturating_sub(SHOWN);
        Err(ProgramError::Failed {
            program: self.program.path(),
            status: self.status,
            message: said.chars().skip(skipped).collect(),
        })
    }
}

impl Default for Programs {
    fn default() -> Self {
        Self::under("/")
    }
}

impl Programs {
    pub fn under(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    pub fn has(&self, program: Program) -> bool {
        self.base.join(program.path()).exists()
    }

    pub fn run(
        &self,
        program: Program,
        args: &[&str],
        input: Option<&str>,
    ) -> Result<Answer, ProgramError> {
        let not_run = |source| ProgramError::NotRun {
            program: program.path(),
            source,
        };
        let mut child = Command::new(self.base.join(program.path()))
            .args(args)
            .env_clear()
            .env("PATH", PATH)
            .env("LC_ALL", "C")
            .env("DEBIAN_FRONTEND", "noninteractive")
            .current_dir("/")
            .stdin(match input {
                Some(_) => Stdio::piped(),
                None => Stdio::null(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(not_run)?;
        let fed = child.stdin.take().zip(input).map(|(mut pipe, input)| {
            let input = input.to_owned();
            in_background(move || pipe.write_all(input.as_bytes()))
        });
        let out = child.stdout.take().map(|pipe| in_background(|| kept(pipe)));
        let err = child.stderr.take().map(|pipe| in_background(|| kept(pipe)));
        let patience = program.patience();
        let status = match ended_within(&mut child, patience) {
            Ok(Some(status)) => status,
            Ok(None) => {
                end(&mut child).map_err(not_run)?;
                return Err(ProgramError::TooLong {
                    program: program.path(),
                    after: patience,
                });
            }
            Err(error) => {
                end(&mut child).map_err(not_run)?;
                return Err(not_run(error));
            }
        };
        let answer = Answer {
            program,
            status,
            out: said(out).map_err(not_run)?,
            err: said(err).map_err(not_run)?,
        };
        if answer.is_success()
            && let Some(fed) = fed
        {
            last_words(&fed).map_err(not_run)?;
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

fn last_words<T>(receiver: &Receiver<io::Result<T>>) -> io::Result<T> {
    receiver
        .recv_timeout(LAST_WORDS)
        .map_err(|_| io::Error::other("a pipe of the program stays open after its end"))?
}

fn said(receiver: Option<Receiver<io::Result<Vec<u8>>>>) -> io::Result<String> {
    let receiver = receiver.ok_or_else(|| io::Error::other("the program has no pipe"))?;
    Ok(String::from_utf8_lossy(&last_words(&receiver)?).into_owned())
}

fn kept(mut pipe: impl Read) -> io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    pipe.by_ref().take(KEPT).read_to_end(&mut kept)?;
    io::copy(&mut pipe, &mut io::sink())?;
    Ok(kept)
}

fn ended_within(child: &mut Child, patience: Duration) -> io::Result<Option<ExitStatus>> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if started.elapsed() >= patience {
            return Ok(None);
        }
        thread::sleep(LOOK_EVERY);
    }
}

fn end(child: &mut Child) -> io::Result<()> {
    let group = Pid::from_child(child);
    signalled(kill_process_group(group, Signal::TERM))?;
    if ended_within(child, GRACE)?.is_none() {
        signalled(kill_process_group(group, Signal::KILL))?;
        child.wait()?;
    }
    Ok(())
}

fn signalled(sent: Result<(), Errno>) -> io::Result<()> {
    match sent {
        Ok(()) | Err(Errno::SRCH) => Ok(()),
        Err(error) => Err(error.into()),
    }
}
