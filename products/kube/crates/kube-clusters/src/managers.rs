use keel::prelude::*;
use keel::sdk::tokio::sync::OnceCell;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::ownership::{self, Application, Owner};
use keel_kube_client::{Client, Discovery, Error, Object, Scope, Workload};

use crate::probe;
use crate::workload_actions::Actor;
use crate::workload_page::{LIMIT, within};

const POD: &str = "Pod";
const ARGO: &str = "argoproj.io";
const APPLICATIONS: &str = "applications";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Doubt {
    Unread(Error),
    Partial,
}

impl Doubt {
    pub(crate) fn refusal(self, actor: &Actor, partial: &'static str) -> KeelError {
        match self {
            Self::Unread(error) => actor.unread(&error),
            Self::Partial => KeelError::conflict(partial),
        }
    }
}

struct Deployed {
    applications: Vec<Application>,
    doubt: Option<Doubt>,
}

impl Deployed {
    async fn read(client: &Client, permitted: &Scope, until: Instant) -> Self {
        let read = within(until, client.applications(permitted)).await;
        let doubt = match &read {
            Ok(None) => None,
            Ok(Some(_)) => (*permitted != Scope::All).then_some(Doubt::Partial),
            Err(Error::Forbidden { .. }) => {
                may_serve(client, until).await.then_some(Doubt::Partial)
            }
            Err(error) => Some(Doubt::Unread(error.clone())),
        };
        Self {
            applications: read.ok().flatten().unwrap_or_default(),
            doubt,
        }
    }

    fn owner(&self, of: impl Fn(&[Application]) -> Option<Owner>) -> Result<Option<Owner>, Doubt> {
        match (of(&self.applications), &self.doubt) {
            (None, Some(doubt)) => Err(doubt.clone()),
            (owner, _) => Ok(owner),
        }
    }
}

pub(crate) async fn owned(
    client: &Client,
    live: &Workload,
    permitted: &Scope,
    until: Instant,
) -> Result<Option<Owner>, Doubt> {
    Deployed::read(client, permitted, until)
        .await
        .owner(|applications| ownership::of(live, applications))
}

pub(crate) struct Managers {
    permitted: Scope,
    deployed: OnceCell<Deployed>,
}

impl Managers {
    pub(crate) fn new(permitted: Scope) -> Self {
        Self {
            permitted,
            deployed: OnceCell::new(),
        }
    }

    pub(crate) async fn owner(
        &self,
        client: &Client,
        object: &Object,
        last: Instant,
    ) -> Result<Option<Owner>, Doubt> {
        if is_made(object) {
            return Ok(object.marked());
        }
        self.deployed
            .get_or_init(|| {
                let until = last.min(Instant::now() + LIMIT);
                Deployed::read(client, &self.permitted, until)
            })
            .await
            .owner(|applications| ownership::of_object(object, applications))
    }
}

async fn may_serve(client: &Client, until: Instant) -> bool {
    match within(until, client.discovery()).await {
        Ok(Discovery::Known(found)) => {
            let is_served = found
                .resources
                .iter()
                .any(|own| own.group == ARGO && own.plural == APPLICATIONS);
            is_served || found.silent.iter().any(|silent| silent == ARGO)
        }
        Ok(Discovery::Unknown) => true,
        Err(error) => {
            tracing::debug!(
                server = %client.server(),
                reason = probe::reason(&error),
                "a cluster did not name its own kinds"
            );
            true
        }
    }
}

fn is_made(object: &Object) -> bool {
    let kind = object.kind();
    kind.group().is_empty() && kind.kind() == POD && matches!(object.owner(), Ok(Some(_)))
}
