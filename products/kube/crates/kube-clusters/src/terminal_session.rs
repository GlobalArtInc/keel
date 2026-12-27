use keel::prelude::*;
use keel::sdk::terminal::{End, FrameError, TerminalSession, relay};
use keel_kube_client::{Ending, Size, Terminal};

use crate::log_tail::{Ground, Voice};
use crate::workload_page::clean;

const END_EXITED: &str = "kube.pod.terminal.end.exited";
const END_FAILED: &str = "kube.pod.terminal.end.failed";
const END_NO_SHELL: &str = "kube.pod.terminal.end.no_shell";
const END_REFUSED: &str = "kube.pod.terminal.end.refused";
const END_SILENT: &str = "kube.pod.terminal.end.silent";
const END_BROKEN: &str = "kube.pod.terminal.end.broken";
const END_LOST: &str = "kube.pod.terminal.end.lost";
const END_QUIET: &str = "kube.pod.terminal.end.quiet";
const END_CHANGED: &str = "kube.pod.terminal.end.changed";
const END_UNCHECKED: &str = "kube.pod.terminal.end.unchecked";
const END_MISUSED: &str = "kube.pod.terminal.end.misused";

pub(crate) struct Session<G> {
    pub ground: G,
    pub db: Db,
    pub subject: String,
    pub voice: Voice,
}

impl<G: Ground> Session<G> {
    pub(crate) fn open(self, terminal: Terminal) -> ByteStream {
        relay(self, terminal)
    }
}

impl<G: Ground> TerminalSession for Session<G> {
    type Remote = Terminal;
    type Ending = Ending;

    async fn holds(&self) -> Result<bool> {
        self.ground.holds(&self.db).await
    }

    fn resize(&self, terminal: &mut Terminal, columns: u16, rows: u16) -> Result<(), FrameError> {
        let size = Size::new(columns, rows).map_err(|_| FrameError::Size)?;
        terminal.resize(size);
        Ok(())
    }

    fn ending(&self, terminal: &Terminal) -> Ending {
        terminal.ending().cloned().unwrap_or(Ending::Lost)
    }

    fn last_line(&self, end: End<Ending>) -> String {
        if let End::Unchecked(error) = &end {
            tracing::warn!(
                subject = self.subject,
                error = error.as_ref().map(tracing::field::display),
                "the access of an open terminal was not checked again"
            );
        }
        let (key, params) = told(end);
        tracing::info!(
            subject = self.subject,
            reason = key,
            "a terminal of a pod ended"
        );
        clean(&self.voice.words(key, &params))
    }
}

fn told(end: End<Ending>) -> (&'static str, Value) {
    let key = match end {
        End::Shell(Ending::Exited(0)) => END_EXITED,
        End::Shell(Ending::Exited(code)) => return (END_FAILED, json!({ "code": code })),
        End::Shell(Ending::Refused { text }) => {
            return (END_REFUSED, json!({ "text": said(&text) }));
        }
        End::Shell(Ending::NoShell) => END_NO_SHELL,
        End::Shell(Ending::Silent) => END_SILENT,
        End::Shell(Ending::Broken) => END_BROKEN,
        End::Shell(Ending::Lost) => END_LOST,
        End::Quiet => END_QUIET,
        End::Changed => END_CHANGED,
        End::Unchecked(_) => END_UNCHECKED,
        End::Misused => END_MISUSED,
    };
    (key, json!({}))
}

pub(crate) fn said(text: &str) -> String {
    clean(text).trim().to_owned()
}

#[cfg(test)]
mod tests {
    use keel::sdk::sea_orm::DatabaseConnection;

    use super::*;

    struct Held;

    impl Ground for Held {
        async fn holds(&self, _: &Db) -> Result<bool> {
            Ok(true)
        }
    }

    #[test]
    fn the_last_line_says_how_a_terminal_ended_without_control_signs() {
        let session = Session {
            ground: Held,
            db: Db::from_connection(DatabaseConnection::Disconnected),
            subject: "home/pod/shop/web-1".to_owned(),
            voice: Voice::of_keys(),
        };
        let text = "container not found\u{1b}[2J\u{7}".to_owned();
        for (end, key, detail) in [
            (End::Shell(Ending::Exited(0)), END_EXITED, ""),
            (End::Shell(Ending::Exited(7)), END_FAILED, " code=7"),
            (End::Shell(Ending::NoShell), END_NO_SHELL, ""),
            (
                End::Shell(Ending::Refused { text }),
                END_REFUSED,
                " text=container not found [2J",
            ),
            (End::Shell(Ending::Silent), END_SILENT, ""),
            (End::Shell(Ending::Broken), END_BROKEN, ""),
            (End::Shell(Ending::Lost), END_LOST, ""),
            (End::Quiet, END_QUIET, ""),
            (End::Changed, END_CHANGED, ""),
            (End::Unchecked(None), END_UNCHECKED, ""),
            (End::Misused, END_MISUSED, ""),
        ] {
            assert_eq!(session.last_line(end), format!("{key}{detail}"));
        }
    }
}
