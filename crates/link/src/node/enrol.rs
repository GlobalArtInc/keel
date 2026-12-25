use std::time::Duration;

use futures::stream::{Stream, try_unfold};
use tokio::time::timeout;

use super::{Address, Unreachable, Wire};
use crate::message::{Apply, Approved, EnrolReply, EnrolRequest, LineError};
use crate::pki::{Fingerprint, PublicKey};
use crate::talk::Talk;
use crate::tls::{ClientStream, EnrolTls, TlsError, check_issued};

const SILENCE: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
pub enum EnrolError {
    #[error(transparent)]
    Unreachable(#[from] Unreachable),
    #[error(transparent)]
    Tls(#[from] TlsError),
    #[error("the connection to the panel broke: {0}")]
    Broken(#[from] LineError),
    #[error("the panel closed the connection without a decision")]
    Closed,
    #[error("the panel has said nothing for {} seconds", SILENCE.as_secs())]
    Silent,
    #[error("the panel approved another installation than the one it proved to be")]
    Installation,
    #[error("the approval cannot be used: {0}")]
    Approval(#[source] TlsError),
}

enum Step {
    Applying(Address, Fingerprint, Box<Apply>),
    Waiting(Box<Pending>),
    Decided,
}

struct Pending {
    talk: Talk<ClientStream<Box<dyn Wire>>>,
    instance: String,
    authority: Fingerprint,
    public_key: PublicKey,
}

pub fn apply(
    panel: Address,
    authority: Fingerprint,
    request: Apply,
) -> impl Stream<Item = Result<EnrolReply, EnrolError>> + Send {
    let step = Step::Applying(panel, authority, Box::new(request));
    try_unfold(step, |step| async {
        let mut pending = match step {
            Step::Applying(panel, authority, request) => {
                Box::new(begin(&panel, authority, *request).await?)
            }
            Step::Waiting(pending) => pending,
            Step::Decided => return Ok(None),
        };
        let reply = pending.reply().await?;
        let step = match &reply {
            EnrolReply::Waiting { .. } => Step::Waiting(pending),
            _ => Step::Decided,
        };
        Ok(Some((reply, step)))
    })
}

async fn begin(
    panel: &Address,
    authority: Fingerprint,
    request: Apply,
) -> Result<Pending, EnrolError> {
    let reached = panel.reach(&EnrolTls::new(authority)?).await?;
    let mut pending = Pending {
        talk: Talk::new(reached.stream),
        instance: reached.instance,
        authority,
        public_key: request.public_key.clone(),
    };
    let request = EnrolRequest::Apply(Box::new(request));
    pending.talk.say(&request).await?;
    Ok(pending)
}

impl Pending {
    async fn reply(&mut self) -> Result<EnrolReply, EnrolError> {
        loop {
            let line = timeout(SILENCE, self.talk.next()).await;
            match line.map_err(|_| EnrolError::Silent)?? {
                Some(EnrolReply::Unknown) => {}
                Some(EnrolReply::Approved(approved)) => {
                    self.check(&approved)?;
                    return Ok(EnrolReply::Approved(approved));
                }
                Some(reply) => return Ok(reply),
                None => return Err(EnrolError::Closed),
            }
        }
    }

    fn check(&self, approved: &Approved) -> Result<(), EnrolError> {
        let authority = approved.authority.expose();
        let shown = Fingerprint::of_certificate(authority)
            .map_err(|error| EnrolError::Approval(error.into()))?;
        if shown != self.authority || approved.instance != self.instance {
            return Err(EnrolError::Installation);
        }
        check_issued(
            authority,
            approved.certificate.expose(),
            &approved.node,
            &approved.instance,
            &self.public_key,
        )
        .map_err(EnrolError::Approval)
    }
}
