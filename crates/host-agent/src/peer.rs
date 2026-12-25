use std::{fmt, io};

use nix::unistd::geteuid;
use tokio::net::UnixStream;

const ROOT: u32 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caller {
    Kernel,
    Link,
    Console,
    Agent,
}

impl fmt::Display for Caller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Kernel => "kernel",
            Self::Link => "link",
            Self::Console => "console",
            Self::Agent => "agent",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Peer {
    pub(crate) uid: u32,
    pub(crate) caller: Caller,
}

impl Peer {
    pub(crate) fn of(uid: u32, admitted: u32, node: bool) -> Option<Self> {
        let caller = if uid == admitted {
            if node { Caller::Link } else { Caller::Kernel }
        } else if uid == ROOT {
            Caller::Console
        } else {
            return None;
        };
        Some(Self { uid, caller })
    }

    pub(crate) fn itself() -> Self {
        Self {
            uid: geteuid().as_raw(),
            caller: Caller::Agent,
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn uid(stream: &UnixStream) -> io::Result<u32> {
    use nix::sys::socket::{getsockopt, sockopt::PeerCredentials};

    getsockopt(stream, PeerCredentials)
        .map(|credentials| credentials.uid())
        .map_err(io::Error::from)
}

#[cfg(target_os = "macos")]
pub(crate) fn uid(stream: &UnixStream) -> io::Result<u32> {
    nix::unistd::getpeereid(stream)
        .map(|(uid, _)| uid.as_raw())
        .map_err(io::Error::from)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
compile_error!(
    "the agent reads peer credentials with SO_PEERCRED on Linux or getpeereid on macOS; no other target is supported"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_admitted_uid_comes_before_root_and_a_third_uid_is_nobody() {
        const KEEL: u32 = 990;
        for (uid, admitted, node, caller) in [
            (KEEL, KEEL, false, Some(Caller::Kernel)),
            (KEEL, KEEL, true, Some(Caller::Link)),
            (ROOT, KEEL, false, Some(Caller::Console)),
            (ROOT, KEEL, true, Some(Caller::Console)),
            (ROOT, ROOT, false, Some(Caller::Kernel)),
            (ROOT, ROOT, true, Some(Caller::Link)),
            (KEEL + 1, KEEL, false, None),
            (KEEL + 1, KEEL, true, None),
            (KEEL, ROOT, false, None),
        ] {
            assert_eq!(
                Peer::of(uid, admitted, node),
                caller.map(|caller| Peer { uid, caller }),
                "uid {uid}, admitted {admitted}, node {node}"
            );
        }
    }
}
