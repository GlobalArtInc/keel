use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use keel_types::{Boot, Descriptor, Envelope};
use nix::unistd::{Uid, User, geteuid};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use super::frame::Frame;
use crate::dispatcher::CallOptions;
use crate::http::Catalogue;

pub struct Client {
    path: PathBuf,
    answered: bool,
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("could not connect to the control socket {path}: {source}")]
    Connect {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "the control socket closed the connection without an answer; it admits the unix user the service runs as{}",
        remedy(.user.as_deref())
    )]
    Closed { user: Option<String> },
    #[error("the control socket connection failed: {0}")]
    Io(#[from] io::Error),
    #[error("the frame could not be encoded: {0}")]
    Encode(#[source] serde_json::Error),
    #[error("the control socket answered with something that is not an envelope: {0}")]
    Decode(#[source] serde_json::Error),
}

fn remedy(user: Option<&str>) -> String {
    user.map(|user| format!("; run it as that user: runuser -u {user} -- keel …"))
        .unwrap_or_default()
}

fn other_owner(path: &Path) -> Option<String> {
    let owner = Uid::from_raw(fs::symlink_metadata(path).ok()?.uid());
    if owner == geteuid() {
        return None;
    }
    User::from_uid(owner).ok()?.map(|user| user.name)
}

impl Client {
    pub async fn connect(path: &Path) -> Result<Self, ClientError> {
        let stream = UnixStream::connect(path)
            .await
            .map_err(|source| ClientError::Connect {
                path: path.to_owned(),
                source,
            })?;
        let (read, writer) = stream.into_split();
        Ok(Self {
            path: path.to_owned(),
            answered: false,
            reader: BufReader::new(read),
            writer,
        })
    }

    pub async fn call(
        &mut self,
        func: &str,
        params: Value,
        options: CallOptions,
    ) -> Result<Envelope<Value>, ClientError> {
        self.call_as(func, params, None, options).await
    }

    pub async fn call_as(
        &mut self,
        func: &str,
        params: Value,
        run_as: Option<&str>,
        options: CallOptions,
    ) -> Result<Envelope<Value>, ClientError> {
        self.send(&Frame::Call {
            func: func.to_owned(),
            params,
            request_id: options.request_id,
            idempotency_key: options.idempotency_key,
            run_as: run_as.map(str::to_owned),
        })
        .await
    }

    pub async fn describe(&mut self, name: &str) -> Result<Envelope<Descriptor>, ClientError> {
        self.send(&Frame::describe(name)).await
    }

    pub async fn i18n(&mut self, lang: &str) -> Result<Envelope<Catalogue>, ClientError> {
        self.send(&Frame::i18n(lang)).await
    }

    pub async fn boot(&mut self) -> Result<Envelope<Boot>, ClientError> {
        self.send(&Frame::Boot).await
    }

    pub async fn send<T: DeserializeOwned>(
        &mut self,
        frame: &Frame,
    ) -> Result<Envelope<T>, ClientError> {
        let line = frame.to_line().map_err(ClientError::Encode)?;
        self.exchange(&line).await
    }

    pub async fn send_raw<T: DeserializeOwned>(
        &mut self,
        line: &str,
    ) -> Result<Envelope<T>, ClientError> {
        if line.ends_with('\n') {
            self.exchange(line).await
        } else {
            self.exchange(&format!("{line}\n")).await
        }
    }

    async fn exchange<T: DeserializeOwned>(
        &mut self,
        line: &str,
    ) -> Result<Envelope<T>, ClientError> {
        let answer = self.answer(line).await;
        let answer = answer.map_err(|error| self.failure(error))?;
        self.answered = true;
        serde_json::from_str(&answer).map_err(ClientError::Decode)
    }

    async fn answer(&mut self, line: &str) -> io::Result<String> {
        self.writer.write_all(line.as_bytes()).await?;
        self.writer.flush().await?;
        let mut answer = String::new();
        if self.reader.read_line(&mut answer).await? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the service closed it without an answer",
            ));
        }
        Ok(answer)
    }

    fn failure(&self, error: io::Error) -> ClientError {
        match error.kind() {
            io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::UnexpectedEof
                if !self.answered =>
            {
                ClientError::Closed {
                    user: other_owner(&self.path),
                }
            }
            _ => ClientError::Io(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::net::UnixListener;

    use super::*;

    #[tokio::test]
    async fn a_connection_cut_before_the_first_answer_says_who_is_admitted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let mut client = Client::connect(&path).await.unwrap();
        for kind in [
            io::ErrorKind::BrokenPipe,
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::UnexpectedEof,
        ] {
            let failure = client.failure(kind.into());
            assert!(
                matches!(failure, ClientError::Closed { user: None }),
                "{kind}: {failure}"
            );
        }
        drop(listener.accept().await.unwrap());
        let failure = client.boot().await.unwrap_err();
        assert!(matches!(failure, ClientError::Closed { .. }), "{failure}");
        client.answered = true;
        let failure = client.boot().await.unwrap_err();
        assert!(matches!(failure, ClientError::Io(_)), "{failure}");
    }

    #[test]
    fn a_closed_connection_names_the_command_when_the_owner_is_another_user() {
        let told = ClientError::Closed {
            user: Some("keel".to_owned()),
        };
        assert_eq!(
            told.to_string(),
            "the control socket closed the connection without an answer; it admits the unix user the service runs as; run it as that user: runuser -u keel -- keel …"
        );
        let own = ClientError::Closed { user: None };
        assert!(own.to_string().ends_with("the service runs as"), "{own}");
    }
}
