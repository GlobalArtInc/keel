use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use keel::prelude::*;
use keel::sdk::tokio::sync::{Semaphore, oneshot};
use keel::sdk::tokio::task::JoinSet;

const AT_ONCE: usize = 8;

pub struct Lanes {
    busy: Arc<Mutex<BTreeSet<String>>>,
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
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(tasks) = tasks.as_mut() else {
            return false;
        };
        while let Some(ended) = tasks.try_join_next() {
            if let Err(error) = ended {
                tracing::error!(error = %error, "a poll of a cluster did not finish");
            }
        }
        let Some(lane) = Lane::take(&self.busy, cluster) else {
            return false;
        };
        let slots = Arc::clone(&self.slots);
        tasks.spawn(async move {
            let _lane = lane;
            let Ok(_slot) = slots.acquire_owned().await else {
                return;
            };
            work.await;
        });
        true
    }

    pub(crate) fn hand<F>(&self, cluster: &str, work: F) -> Option<oneshot::Receiver<F::Output>>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let (tell, told) = oneshot::channel();
        self.start(cluster, async move {
            if tell.send(work.await).is_err() {
                tracing::debug!("nobody waits for the outcome of a poll any more");
            }
        })
        .then_some(told)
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
    busy: Arc<Mutex<BTreeSet<String>>>,
    cluster: String,
}

impl Lane {
    fn take(busy: &Arc<Mutex<BTreeSet<String>>>, cluster: &str) -> Option<Self> {
        busy.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(cluster.to_owned())
            .then(|| Self {
                busy: Arc::clone(busy),
                cluster: cluster.to_owned(),
            })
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
