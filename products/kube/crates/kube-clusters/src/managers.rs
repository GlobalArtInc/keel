use keel::prelude::*;
use keel::sdk::tokio::sync::OnceCell;
use keel::sdk::tokio::time::Instant;
use keel_kube_client::ownership::{self, Application, Owner};
use keel_kube_client::{Client, Error, Object, Scope, Workload};

use crate::workload_actions::Actor;
use crate::workload_page::within;

const POD: &str = "Pod";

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
    async fn read(client: &Client, reading: &Scope, until: Instant) -> Self {
        let read = within(until, client.applications(reading)).await;
        let doubt = match &read {
            Ok(None) => None,
            Ok(Some(_)) => (*reading != Scope::All).then_some(Doubt::Partial),
            Err(Error::Forbidden { .. }) => Some(Doubt::Partial),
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
    reading: &Scope,
    until: Instant,
) -> Result<Option<Owner>, Doubt> {
    Deployed::read(client, reading, until)
        .await
        .owner(|applications| ownership::of(live, applications))
}

pub(crate) struct Managers {
    reading: Scope,
    deployed: OnceCell<Deployed>,
}

impl Managers {
    pub(crate) fn new(reading: Scope) -> Self {
        Self {
            reading,
            deployed: OnceCell::new(),
        }
    }

    pub(crate) async fn owner(
        &self,
        client: &Client,
        object: &Object,
        until: Instant,
    ) -> Result<Option<Owner>, Doubt> {
        if is_made(object) {
            return Ok(object.marked());
        }
        self.deployed
            .get_or_init(|| Deployed::read(client, &self.reading, until))
            .await
            .owner(|applications| ownership::of_object(object, applications))
    }
}

fn is_made(object: &Object) -> bool {
    let kind = object.kind();
    kind.group().is_empty() && kind.kind() == POD && matches!(object.owner(), Ok(Some(_)))
}
