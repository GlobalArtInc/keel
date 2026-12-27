use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::sync::{Mutex, PoisonError};

use keel::prelude::*;
use keel::sdk::tokio::sync::{Semaphore, oneshot};
use keel::sdk::tokio::task::JoinSet;

const AT_ONCE: usize = 8;

type Busy = Arc<Mutex<BTreeMap<String, Stage>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    Waiting,
    Working,
}

pub(crate) enum Closed {
    Stopped,
    Taken(Stage),
}

pub struct Lanes {
    busy: Busy,
    slots: Arc<Semaphore>,
    tasks: Mutex<Option<JoinSet<()>>>,
}

impl Default for Lanes {
    fn default() -> Self {
        Self {
            busy: Arc::default(),
            slots: Arc::new(Semaphore::new(AT_ONCE)),
            tasks: Mutex::new(Some(JoinSet::new())),
        }
    }
}

impl Lanes {
    pub fn start<F>(&self, cluster: &str, work: F) -> bool
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.enter(cluster, work).is_ok()
    }

    fn enter<F>(&self, cluster: &str, work: F) -> std::result::Result<(), Closed>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let tasks = tasks.as_mut().ok_or(Closed::Stopped)?;
        while let Some(ended) = tasks.try_join_next() {
            if let Err(error) = ended {
                tracing::error!(error = %error, "a poll of a cluster did not finish");
            }
        }
        let lane = Lane::take(&self.busy, cluster).map_err(Closed::Taken)?;
        let slots = Arc::clone(&self.slots);
        tasks.spawn(async move {
            let held = lane;
            let Ok(_slot) = slots.acquire_owned().await else {
                return;
            };
            held.works();
            work.await;
        });
        Ok(())
    }

    pub(crate) fn stage(&self, cluster: &str) -> Option<Stage> {
        self.busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(cluster)
            .copied()
    }

    pub(crate) fn hand<F>(
        &self,
        cluster: &str,
        work: F,
    ) -> std::result::Result<oneshot::Receiver<F::Output>, Closed>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let (tell, told) = oneshot::channel();
        self.enter(cluster, async move {
            if tell.send(work.await).is_err() {
                tracing::debug!("nobody waits for the outcome of a poll any more");
            }
        })?;
        Ok(told)
    }

    pub async fn stop(&self) {
        let taken = self
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut tasks) = taken {
            tasks.shutdown().await;
        }
    }
}

struct Lane {
    busy: Busy,
    cluster: String,
}

impl Lane {
    fn take(busy: &Busy, cluster: &str) -> std::result::Result<Self, Stage> {
        let mut lanes = busy.lock().unwrap_or_else(PoisonError::into_inner);
        match lanes.entry(cluster.to_owned()) {
            Entry::Occupied(taken) => Err(*taken.get()),
            Entry::Vacant(free) => {
                free.insert(Stage::Waiting);
                Ok(Self {
                    busy: Arc::clone(busy),
                    cluster: cluster.to_owned(),
                })
            }
        }
    }

    fn works(&self) {
        self.busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(self.cluster.clone(), Stage::Working);
    }
}

impl Drop for Lane {
    fn drop(&mut self) {
        self.busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.cluster);
    }
}
