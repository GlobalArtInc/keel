use std::fmt;
use std::io;

use serde::de::{self, DeserializeOwned};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::pki::PublicKey;

pub const REVISION: u32 = 1;
pub const LINE_LIMIT: usize = 64 * 1024;

pub(crate) const TEXT_LIMIT: usize = 256;
pub(crate) const LARGEST: i64 = (1 << 53) - 1;

const CHUNK: usize = 4096;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum NodeMessage {
    Hello(Hello),
    Beat(Beat),
    Facts {
        agent: Value,
    },
    Renewed {
        id: String,
        public_key: PublicKey,
    },
    Bye {
        reason: String,
    },
    #[serde(other, skip_serializing)]
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PanelMessage {
    Welcome(Welcome),
    Refused {
        reason: Refusal,
    },
    Ack {
        #[serde(deserialize_with = "count")]
        seq: i64,
        #[serde(deserialize_with = "count")]
        time: i64,
        recorded: bool,
    },
    Ask,
    Renew {
        id: String,
    },
    Issued {
        id: String,
        certificate: Hidden,
    },
    Bye {
        reason: String,
    },
    #[serde(other, skip_serializing)]
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum EnrolRequest {
    Apply(Box<Apply>),
    #[serde(other, skip_serializing)]
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum EnrolReply {
    Waiting {
        #[serde(deserialize_with = "count")]
        time: i64,
    },
    Approved(Approved),
    Refused {
        reason: EnrolRefusal,
    },
    #[serde(other, skip_serializing)]
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    pub node: String,
    pub instance: String,
    pub revision: u32,
    pub service: String,
    #[serde(deserialize_with = "count")]
    pub term: i64,
    #[serde(deserialize_with = "count")]
    pub session: i64,
    pub proof: Option<Hidden>,
    pub boot: String,
    pub run: String,
    #[serde(deserialize_with = "count")]
    pub time: i64,
    pub agent: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Beat {
    #[serde(deserialize_with = "count")]
    pub seq: i64,
    #[serde(deserialize_with = "count")]
    pub time: i64,
    pub boot: String,
    pub agent: AgentState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentState {
    Up,
    Down,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Welcome {
    #[serde(deserialize_with = "count")]
    pub term: i64,
    pub revision: u32,
    pub keel: String,
    #[serde(deserialize_with = "count")]
    pub time: i64,
    #[serde(deserialize_with = "count")]
    pub session: i64,
    pub proof: Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Refusal {
    Revoked,
    Superseded,
    Unknown,
    Waiting,
    Copied,
    Panel,
    #[serde(other, skip_serializing)]
    Unfamiliar,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Apply {
    pub key: Hidden,
    pub public_key: PublicKey,
    pub name: String,
    pub os: String,
    pub version: String,
    pub arch: String,
    pub boot: String,
    #[serde(deserialize_with = "count")]
    pub time: i64,
    pub keep: Option<Kept>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    pub node: String,
    pub instance: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Approved {
    pub node: String,
    pub instance: String,
    pub certificate: Hidden,
    pub authority: Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EnrolRefusal {
    Key,
    Used,
    Expired,
    Rejected,
    Node,
    Instance,
    Clock,
    #[serde(other, skip_serializing)]
    Unfamiliar,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Hidden(String);

impl Hidden {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Hidden {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[hidden]")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LineError {
    #[error("the line could not be read: {0}")]
    Io(#[from] io::Error),
    #[error("the line is longer than {LINE_LIMIT} bytes")]
    TooLong,
    #[error("the connection ended in the middle of a line")]
    Cut,
    #[error("the line is not a message this version reads, column {column}")]
    Malformed { column: usize },
    #[error("the message cannot be written: {0}")]
    Unwritable(#[source] serde_json::Error),
}

pub fn line<T: Serialize>(message: &T) -> Result<Vec<u8>, LineError> {
    let mut line = serde_json::to_vec(message).map_err(LineError::Unwritable)?;
    if line.len() > LINE_LIMIT {
        return Err(LineError::TooLong);
    }
    line.push(b'\n');
    Ok(line)
}

pub struct LineReader<R> {
    from: R,
    buffer: Vec<u8>,
    searched: usize,
}

impl<R: AsyncRead + Unpin> LineReader<R> {
    pub fn new(from: R) -> Self {
        Self {
            from,
            buffer: Vec::new(),
            searched: 0,
        }
    }

    pub async fn next<T: DeserializeOwned>(&mut self) -> Result<Option<T>, LineError> {
        let Some(line) = self.line().await? else {
            return Ok(None);
        };
        serde_json::from_slice(&line)
            .map(Some)
            .map_err(|error| LineError::Malformed {
                column: error.column(),
            })
    }

    pub(crate) async fn drain(&mut self) -> io::Result<()> {
        self.buffer = Vec::new();
        self.searched = 0;
        let mut chunk = [0; CHUNK];
        while self.from.read(&mut chunk).await? > 0 {}
        Ok(())
    }

    async fn line(&mut self) -> Result<Option<Vec<u8>>, LineError> {
        loop {
            let unseen = &self.buffer[self.searched..];
            if let Some(end) = unseen.iter().position(|byte| *byte == b'\n') {
                let rest = self.buffer.split_off(self.searched + end + 1);
                let mut line = std::mem::replace(&mut self.buffer, rest);
                line.pop();
                self.searched = 0;
                return Ok(Some(line));
            }
            self.searched = self.buffer.len();
            let room = (LINE_LIMIT + 1).saturating_sub(self.buffer.len());
            if room == 0 {
                return Err(LineError::TooLong);
            }
            let mut chunk = [0; CHUNK];
            let read = self.from.read(&mut chunk[..room.min(CHUNK)]).await?;
            if read == 0 {
                return if self.buffer.is_empty() {
                    Ok(None)
                } else {
                    Err(LineError::Cut)
                };
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }
}

pub(crate) fn tidy(text: &str) -> String {
    text.chars()
        .take(TEXT_LIMIT)
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

fn count<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    let number = i64::deserialize(deserializer)?;
    if (0..=LARGEST).contains(&number) {
        Ok(number)
    } else {
        Err(de::Error::custom("the number is out of range"))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::io::{AsyncWriteExt, duplex, repeat};

    use super::*;
    use crate::pki::NodeKey;

    fn again<T: Serialize + DeserializeOwned>(message: Value) {
        let read: T = serde_json::from_value(message.clone()).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), message);
    }

    #[test]
    fn every_message_keeps_the_form_of_the_wire() {
        let key = NodeKey::generate().unwrap().public_key().clone();
        let key = key.to_string();
        for message in [
            json!({"type": "hello", "node": "N", "instance": "I", "revision": 1, "service": "0.9.0",
                "term": 0, "session": 0, "proof": null, "boot": "b", "run": "r", "time": 1, "agent": null}),
            json!({"type": "hello", "node": "N", "instance": "I", "revision": 1, "service": "0.9.0",
                "term": 1, "session": 1, "proof": "p", "boot": "b", "run": "r", "time": 1, "agent": {}}),
            json!({"type": "beat", "seq": 1, "time": 1, "boot": "b", "agent": "down"}),
            json!({"type": "facts", "agent": {"ops": []}}),
            json!({"type": "renewed", "id": "1", "publicKey": key}),
            json!({"type": "bye", "reason": "stop"}),
        ] {
            again::<NodeMessage>(message);
        }
        for message in [
            json!({"type": "welcome", "term": 1, "revision": 1, "keel": "0.9.0", "time": 1, "session": 1,
                "proof": "p"}),
            json!({"type": "refused", "reason": "superseded"}),
            json!({"type": "refused", "reason": "panel"}),
            json!({"type": "ack", "seq": 1, "time": 1, "recorded": true}),
            json!({"type": "ask"}),
            json!({"type": "renew", "id": "1"}),
            json!({"type": "issued", "id": "1", "certificate": "pem"}),
        ] {
            again::<PanelMessage>(message);
        }
        again::<EnrolRequest>(
            json!({"type": "apply", "key": "k", "publicKey": key, "name": "n", "os": "o", "version": "v",
                "arch": "a", "boot": "b", "time": 1, "keep": {"node": "N", "instance": "I"}}),
        );
        for message in [
            json!({"type": "waiting", "time": 1}),
            json!({"type": "approved", "node": "N", "instance": "I", "certificate": "c", "authority": "a"}),
            json!({"type": "refused", "reason": "clock"}),
        ] {
            again::<EnrolReply>(message);
        }
    }

    #[tokio::test]
    async fn an_unknown_kind_field_or_reason_leaves_the_reader_alive() {
        let lines = concat!(
            r#"{"type":"later","x":1}"#,
            "\n",
            r#"{"type":"refused","reason":"later","x":1}"#,
            "\n",
            r#"{"type":"ask","x":{"y":[1]}}"#,
            "\n"
        );
        let mut reader = LineReader::new(lines.as_bytes());
        assert!(matches!(
            reader.next().await,
            Ok(Some(PanelMessage::Unknown))
        ));
        assert!(matches!(
            reader.next().await,
            Ok(Some(PanelMessage::Refused {
                reason: Refusal::Unfamiliar
            }))
        ));
        assert!(matches!(reader.next().await, Ok(Some(PanelMessage::Ask))));
        assert!(matches!(reader.next::<PanelMessage>().await, Ok(None)));
        assert!(matches!(
            line(&PanelMessage::Unknown),
            Err(LineError::Unwritable(_))
        ));
    }

    #[tokio::test]
    async fn a_line_of_the_limit_is_read_and_a_longer_one_stops_the_reader() {
        let fits = format!("\"{}\"\n", "a".repeat(LINE_LIMIT - 2));
        let mut reader = LineReader::new(fits.as_bytes());
        let read: Option<String> = reader.next().await.unwrap();
        assert_eq!(read.unwrap().len(), LINE_LIMIT - 2);

        let mut reader = LineReader::new(repeat(b'a'));
        for _ in 0..3 {
            assert!(matches!(
                reader.next::<Value>().await,
                Err(LineError::TooLong)
            ));
            assert_eq!(reader.buffer.len(), LINE_LIMIT + 1);
        }
        assert!(matches!(
            line(&"a".repeat(LINE_LIMIT)),
            Err(LineError::TooLong)
        ));
    }

    #[tokio::test]
    async fn a_half_line_survives_a_dropped_read_and_is_never_a_message_at_the_end() {
        let (mut far, near) = duplex(1024);
        let mut reader = LineReader::new(near);
        far.write_all(b"[1,").await.unwrap();
        tokio::select! {
            biased;
            _ = reader.next::<Value>() => panic!("the line has not ended"),
            () = std::future::ready(()) => {}
        }
        far.write_all(b"2]\n[3]").await.unwrap();
        drop(far);
        assert_eq!(reader.next::<Value>().await.unwrap(), Some(json!([1, 2])));
        assert!(matches!(reader.next::<Value>().await, Err(LineError::Cut)));
    }

    #[tokio::test]
    async fn a_broken_line_or_a_number_out_of_range_is_an_error_that_does_not_quote_the_line() {
        for broken in [
            r#"{"type":"ack","seq":-1,"time":0,"recorded":true}"#,
            r#"{"type":"ack","seq":0,"time":9223372036854775807,"recorded":true}"#,
            r#"{"type":"ack","seq":"secret","time":0,"recorded":true}"#,
            r#"{"type":"ack","seq":0,"time":0}"#,
            r#"{"seq":0}"#,
            "secret",
            "",
            &"[".repeat(10_000),
        ] {
            let text = format!("{broken}\n");
            let mut reader = LineReader::new(text.as_bytes());
            let error = reader.next::<PanelMessage>().await.err().unwrap();
            assert!(matches!(error, LineError::Malformed { .. }), "{broken}");
            assert!(!format!("{error} {error:?}").contains("secret"));
        }
    }

    #[test]
    fn debug_shows_neither_keys_nor_certificates_nor_proofs() {
        let public_key = NodeKey::generate().unwrap().public_key().clone();
        let encoded = public_key.to_string();
        let secret = "NODE-AAAA-BBBB-CCCC-DDDD";
        let apply = EnrolRequest::Apply(Box::new(Apply {
            key: Hidden::new(secret),
            public_key,
            name: "n".to_owned(),
            os: "o".to_owned(),
            version: "v".to_owned(),
            arch: "a".to_owned(),
            boot: "b".to_owned(),
            time: 1,
            keep: None,
        }));
        let approved = EnrolReply::Approved(Approved {
            node: "N".to_owned(),
            instance: "I".to_owned(),
            certificate: Hidden::new(secret),
            authority: Hidden::new(secret),
        });
        let issued = PanelMessage::Issued {
            id: "1".to_owned(),
            certificate: Hidden::new(secret),
        };
        let hello = NodeMessage::Hello(Hello {
            node: "N".to_owned(),
            instance: "I".to_owned(),
            revision: 1,
            service: "s".to_owned(),
            term: 1,
            session: 1,
            proof: Some(Hidden::new(secret)),
            boot: "b".to_owned(),
            run: "r".to_owned(),
            time: 1,
            agent: None,
        });
        let welcome = PanelMessage::Welcome(Welcome {
            term: 1,
            revision: 1,
            keel: "k".to_owned(),
            time: 1,
            session: 1,
            proof: Hidden::new(secret),
        });
        for text in [
            format!("{hello:?}"),
            format!("{welcome:?}"),
            format!("{apply:?}"),
            format!("{approved:?}"),
            format!("{issued:?}"),
        ] {
            assert!(!text.contains(secret) && !text.contains(&encoded), "{text}");
        }
    }
}
