use keel::prelude::*;
use keel::sdk::tokio::sync::Semaphore;
use keel::sdk::tokio::task;

pub(crate) const ERROR_GATE: &str = "import.error.gate";

pub(crate) struct Gate(Semaphore);

pub(crate) static PARSING: Gate = Gate::new();

impl Gate {
    pub(crate) const fn new() -> Self {
        Self(Semaphore::const_new(1))
    }

    pub(crate) async fn start<F>(&'static self, work: F) -> Result<()>
    where
        F: FnOnce() + Send + 'static,
    {
        let permit = self
            .0
            .acquire()
            .await
            .map_err(|error| KeelError::internal(ERROR_GATE).source(error))?;
        task::spawn_blocking(move || {
            work();
            drop(permit);
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

    use keel::sdk::tokio;
    use keel::sdk::tokio::sync::oneshot;

    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn the_work_runs_on_a_blocking_thread_while_the_executor_keeps_running() {
        static GATE: Gate = Gate::new();
        let executor = thread::current().id();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (report, worker) = oneshot::channel();
        GATE.start(move || {
            held.recv().expect("released");
            report.send(thread::current().id()).expect("the test waits");
        })
        .await
        .expect("started");
        tokio::time::sleep(Duration::from_millis(20)).await;
        release.send(()).expect("the work waits");
        assert_ne!(worker.await.expect("reported"), executor);
    }

    #[tokio::test]
    async fn one_work_at_a_time_even_when_the_caller_that_started_it_is_gone() {
        static GATE: Gate = Gate::new();
        static INSIDE: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        static DONE: AtomicUsize = AtomicUsize::new(0);
        let enter = || {
            let now = INSIDE.fetch_add(1, Ordering::SeqCst) + 1;
            MOST.fetch_max(now, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(50));
            INSIDE.fetch_sub(1, Ordering::SeqCst);
            DONE.fetch_add(1, Ordering::SeqCst);
        };
        let first = tokio::spawn(GATE.start(enter));
        tokio::time::sleep(Duration::from_millis(10)).await;
        first.abort();
        let rest: Vec<_> = (0..3).map(|_| tokio::spawn(GATE.start(enter))).collect();
        for handle in rest {
            handle.await.expect("joined").expect("started");
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            while DONE.load(Ordering::SeqCst) < 4 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("every work ends, the first one too");
        assert_eq!(MOST.load(Ordering::SeqCst), 1);
    }
}
