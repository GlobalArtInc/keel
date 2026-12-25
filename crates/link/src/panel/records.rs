use std::collections::VecDeque;
use std::mem::discriminant;

use futures::future::BoxFuture;
use serde_json::Value;
use tokio::time::timeout;

use super::session::Session;
use super::{Beaten, Panel};
use crate::message::{Beat, Hidden};
use crate::pki::PublicKey;
use crate::talk::settled;

pub(super) enum Record {
    Beat(Beat),
    Facts(Value),
    Renewed { id: String, public_key: PublicKey },
}

pub(super) enum Recorded {
    Beat { seq: i64, beaten: Option<Beaten> },
    Renewed { id: String, certificate: Hidden },
    Nothing,
}

pub(super) struct Records<'a> {
    panel: &'a Panel,
    session: &'a Session,
    running: Option<BoxFuture<'a, Recorded>>,
    waiting: VecDeque<Record>,
}

impl<'a> Records<'a> {
    pub(super) fn new(panel: &'a Panel, session: &'a Session) -> Self {
        Self {
            panel,
            session,
            running: None,
            waiting: VecDeque::new(),
        }
    }

    pub(super) fn add(&mut self, record: Record) {
        let kind = discriminant(&record);
        match self
            .waiting
            .iter_mut()
            .find(|other| discriminant(*other) == kind)
        {
            Some(older) => *older = record,
            None => self.waiting.push_back(record),
        }
        self.go_on();
    }

    pub(super) async fn next(&mut self) -> Recorded {
        let recorded = settled(&mut self.running).await;
        self.go_on();
        recorded
    }

    fn go_on(&mut self) {
        if self.running.is_none()
            && let Some(record) = self.waiting.pop_front()
        {
            self.running = Some(Box::pin(written(self.panel, self.session, record)));
        }
    }
}

async fn written(panel: &Panel, session: &Session, record: Record) -> Recorded {
    let (gate, node) = (&panel.gate, session.node());
    match record {
        Record::Beat(beat) => Recorded::Beat {
            seq: beat.seq,
            beaten: in_time(panel, session, gate.beat(node, session, &beat)).await,
        },
        Record::Facts(agent) => {
            in_time(panel, session, gate.facts(node, session, agent)).await;
            Recorded::Nothing
        }
        Record::Renewed { id, public_key } => {
            let issuing = gate.renewed(node, session, &id, public_key.as_bytes());
            match in_time(panel, session, issuing).await.flatten() {
                Some(certificate) => Recorded::Renewed {
                    id,
                    certificate: Hidden::new(certificate),
                },
                None => Recorded::Nothing,
            }
        }
    }
}

async fn in_time<T>(
    panel: &Panel,
    session: &Session,
    recording: impl Future<Output = T>,
) -> Option<T> {
    let recorded = timeout(panel.limits.recording, recording).await.ok();
    if recorded.is_none() {
        tracing::warn!(node = session.node(), "a message was not recorded in time");
    }
    recorded
}
