use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::task::spawn_blocking;
use tokio::time::sleep;

use crate::Error;

pub(crate) const ANSWER_IDLES: u32 = 5;

#[derive(Default)]
pub(crate) struct Pulse {
    moved: Notify,
    given: AtomicBool,
    stopped: AtomicBool,
}

impl Pulse {
    pub(crate) fn moved(&self) {
        self.moved.notify_one();
    }

    pub(crate) fn given(&self) {
        self.given.store(true, Ordering::Release);
        self.moved();
    }

    fn patience(&self, idle: Duration) -> Duration {
        if self.given.load(Ordering::Acquire) {
            idle.saturating_mul(ANSWER_IDLES)
        } else {
            idle
        }
    }

    pub(crate) fn beat(&self) -> Result<(), Error> {
        self.moved();
        if self.stopped.load(Ordering::Acquire) {
            return Err(Error::Unreachable);
        }
        Ok(())
    }

    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }
}

struct Stop(Arc<Pulse>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

pub(crate) async fn watched<T>(
    idle: Duration,
    pulse: &Pulse,
    work: impl Future<Output = T>,
) -> Result<T, Error> {
    let mut work = pin!(work);
    loop {
        tokio::select! {
            biased;
            done = &mut work => return Ok(done),
            () = pulse.moved.notified() => {}
            () = sleep(pulse.patience(idle)) => return Err(Error::Unreachable),
        }
    }
}

pub(crate) async fn aside<T: Send + 'static>(
    idle: Duration,
    work: impl FnOnce(&Pulse) -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    let stop = Stop(Arc::default());
    let pulse = stop.0.clone();
    let task = spawn_blocking(move || work(&pulse));
    watched(idle, &stop.0, task)
        .await?
        .map_err(|_| Error::other("interrupted"))?
}
