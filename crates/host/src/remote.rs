use std::collections::BTreeMap;
use std::io;
use std::sync::{Mutex, PoisonError, Weak};

use keel_sdk::prelude::*;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::OwnedMutexGuard;

use crate::api::Origin;
use crate::frame::{self, ERROR_UNREACHABLE, failure, undone, unknown, unread};
use crate::term::{Term, begun};

const SHORT: u64 = 64 * 1024;
const ANSWER_LIMIT: u64 = 4 * 1024 * 1024;

pub(crate) struct Remote<'a> {
    pub(crate) origin: &'a Origin,
    pub(crate) node: &'a Id,
    pub(crate) op: &'a str,
    pub(crate) id: u64,
    pub(crate) line: Vec<u8>,
    pub(crate) stream: ByteStream,
    pub(crate) other: Option<String>,
    pub(crate) turns: &'a Turns,
}

impl Remote<'_> {
    pub(crate) async fn execute(self, term: Term) -> Result<Value> {
        let (data, _) = self.asked(term, ANSWER_LIMIT).await?;
        Ok(data)
    }

    pub(crate) async fn open(self, term: Term) -> Result<(Value, ByteStream)> {
        let (data, stream) = self.asked(term, SHORT).await?;
        Ok((data, ByteStream::new(stream)))
    }

    async fn asked(self, term: Term, limit: u64) -> Result<(Value, BufReader<ByteStream>)> {
        let Self {
            origin,
            node,
            op,
            id,
            line,
            stream,
            other,
            turns,
        } = self;
        let whom = format!("the node {node}");
        let mut stream = BufReader::new(stream);
        let taken = term
            .reached(op, &whom, begun(&mut stream, &line))
            .await
            .map_err(|error| undone(error, origin))?;
        let answering = async {
            stream.write_all(&line[taken..]).await?;
            stream.flush().await?;
            answer(&mut stream, limit, turns, node).await
        };
        let (answer, turn) = term
            .reached(op, &whom, answering)
            .await
            .map_err(|error| unknown(error, origin))?;
        if !answer.ends_with(b"\n") {
            return Err(if answer.len() as u64 == limit {
                let detail = format!("the answer of {whom} is over {limit} bytes");
                unread(detail, origin)
            } else {
                let detail = format!("{whom}: the connection ended before the end of the answer");
                unknown(failure(ERROR_UNREACHABLE, detail), origin)
            });
        }
        let data = frame::answer_of_node(id, origin, &answer, op, other.as_deref())?;
        drop(turn);
        Ok((data, stream))
    }
}

async fn answer(
    stream: &mut BufReader<ByteStream>,
    limit: u64,
    turns: &Turns,
    node: &Id,
) -> io::Result<(Vec<u8>, Option<OwnedMutexGuard<()>>)> {
    let mut answer = Vec::new();
    (&mut *stream)
        .take(SHORT)
        .read_until(b'\n', &mut answer)
        .await?;
    if limit == SHORT || answer.ends_with(b"\n") || (answer.len() as u64) < SHORT {
        return Ok((answer, None));
    }
    let turn = turns.wait(node).await;
    stream
        .take(limit - SHORT)
        .read_until(b'\n', &mut answer)
        .await?;
    Ok((answer, Some(turn)))
}

#[derive(Default)]
pub(crate) struct Turns(Mutex<BTreeMap<Id, Weak<tokio::sync::Mutex<()>>>>);

impl Turns {
    async fn wait(&self, node: &Id) -> OwnedMutexGuard<()> {
        let turn = {
            let mut turns = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            turns.retain(|_, turn| turn.strong_count() > 0);
            let known = turns.get(node).and_then(Weak::upgrade);
            known.unwrap_or_else(|| {
                let turn = Arc::default();
                turns.insert(*node, Arc::downgrade(&turn));
                turn
            })
        };
        turn.lock_owned().await
    }

    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        let turns = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        turns
            .values()
            .filter(|turn| turn.strong_count() > 0)
            .count()
    }
}
