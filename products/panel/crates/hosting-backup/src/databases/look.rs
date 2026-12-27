use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::tokio::sync::Mutex as Turn;
use keel::sdk::tokio::time::{Instant, timeout_at};
use keel_dbclient::api::DbClient;
use keel_hosting_db::api::RemotePostgres;

use super::check::{Command, Lacking, State, in_time, lacks, state_of};

const LIMIT: Duration = Duration::from_secs(8);
const KEPT: Duration = Duration::from_secs(10);

pub(super) struct Found {
    pub(super) name: String,
    pub(super) size_bytes: Option<u64>,
    pub(super) owner: Option<String>,
    pub(super) state: State,
}

pub(super) enum Seen {
    Answered {
        databases: Vec<Found>,
        commands: Vec<Command>,
        by_hand: Vec<String>,
    },
    Silent(Option<(String, Value)>),
}

type Slot = Arc<Turn<Option<(Instant, Arc<Seen>)>>>;

#[derive(Default)]
pub(crate) struct Looks(Mutex<HashMap<String, Slot>>);

impl Looks {
    fn slot(&self, server: &str) -> Slot {
        let mut slots = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(slots.entry(server.to_owned()).or_default())
    }

    async fn at(&self, server: &str, look: impl Future<Output = Seen>) -> Arc<Seen> {
        let slot = self.slot(server);
        let mut held = slot.lock().await;
        if let Some((at, seen)) = held.as_ref()
            && at.elapsed() < KEPT
        {
            return Arc::clone(seen);
        }
        let seen = Arc::new(look.await);
        *held = Some((Instant::now(), Arc::clone(&seen)));
        seen
    }
}

pub(super) async fn seen<P>(call: &Call<P>, server: &str) -> Result<Arc<Seen>> {
    let looks = call.require::<Looks>()?;
    let remote = call.require::<dyn RemotePostgres>()?;
    let client = call.require::<dyn DbClient>()?;
    let look = asked(remote.as_ref(), client, call.db(), server);
    Ok(looks.at(server, look).await)
}

async fn asked(
    remote: &dyn RemotePostgres,
    client: Arc<dyn DbClient>,
    db: &Db,
    server: &str,
) -> Seen {
    let deadline = Instant::now() + LIMIT;
    let listed = timeout_at(deadline, async {
        let found = remote.databases(db, server).await?;
        let target = remote.target(db, server).await?;
        Ok::<_, KeelError>((found, target))
    })
    .await;
    let (mut found, target) = match listed {
        Ok(Ok(listed)) => listed,
        Ok(Err(error)) => {
            tracing::warn!(
                server,
                error = %error,
                "a server did not say which databases it has, so the form of its rule shows none"
            );
            let params = Value::Object(error.params().clone());
            return Seen::Silent(Some((error.key().to_owned(), params)));
        }
        Err(_) => {
            tracing::warn!(
                server,
                seconds = LIMIT.as_secs(),
                "a server did not say in time which databases it has, so the form of its rule shows none"
            );
            return Seen::Silent(None);
        }
    };
    found.sort_by(|one, other| one.name.cmp(&other.name));
    let target = Arc::new(target);
    let names = found.iter().map(|database| database.name.clone()).collect();
    let looked = in_time(names, deadline, |name| {
        let (client, target) = (Arc::clone(&client), Arc::clone(&target));
        async move { client.readable(&target, &name).await }
    })
    .await;
    let mut commands = Vec::new();
    let mut by_hand = Vec::new();
    let databases = found
        .into_iter()
        .zip(looked)
        .map(|(database, looked)| {
            let state = state_of(looked.as_ref());
            let mut size_bytes = database.size_bytes;
            if let Some(Ok(readable)) = &looked {
                if lacks(readable, &mut commands)
                    .iter()
                    .any(Lacking::is_large_objects_by_hand)
                {
                    by_hand.push(database.name.clone());
                }
                size_bytes = readable.size_bytes.or(size_bytes);
            }
            Found {
                name: database.name,
                size_bytes,
                owner: database.owner,
                state,
            }
        })
        .collect();
    Seen::Answered {
        databases,
        commands,
        by_hand,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use keel::sdk::futures::future::join;
    use keel::sdk::tokio;

    use super::*;

    #[tokio::test(crate = "keel::sdk::tokio")]
    async fn a_look_at_a_server_is_shared_kept_for_a_while_and_is_of_that_server_only() {
        let looks = Looks::default();
        let taken = &AtomicUsize::new(0);
        let look = || async move {
            tokio::task::yield_now().await;
            taken.fetch_add(1, Ordering::SeqCst);
            Seen::Silent(None)
        };
        let (first, second) = join(looks.at("one", look()), looks.at("one", look())).await;
        assert!(Arc::ptr_eq(&first, &second));
        assert!(Arc::ptr_eq(&first, &looks.at("one", look()).await));
        assert_eq!(taken.load(Ordering::SeqCst), 1);
        looks.at("other", look()).await;
        assert_eq!(taken.load(Ordering::SeqCst), 2);
        if let Some((at, _)) = looks.slot("one").lock().await.as_mut() {
            *at = at.checked_sub(KEPT).expect("an earlier instant");
        }
        assert!(!Arc::ptr_eq(&first, &looks.at("one", look()).await));
        assert_eq!(taken.load(Ordering::SeqCst), 3);
    }
}
