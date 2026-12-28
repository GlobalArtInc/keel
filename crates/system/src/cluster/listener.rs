use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keel_link::panel::{Limits, listen};
use keel_link::tls::{Now, PanelTls};
use keel_sdk::serde_json::json;
use keel_sdk::{Clock, Result};
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio::time::sleep;

use super::authority::Current;
use super::config::SECTION;
use super::gate::Keeper;
use crate::notify::api::{ProblemSource, Raise, Severity};

pub const PROBLEM_LISTEN: &str = "cluster.listen";

const RECHECK: Duration = Duration::from_secs(60);
const AGAIN: Duration = Duration::from_secs(5);

struct Failed {
    address: SocketAddr,
    reason: String,
}

#[derive(Default)]
pub(super) struct Listener(Mutex<Option<Failed>>);

impl Listener {
    pub(super) fn problem(self: &Arc<Self>) -> ProblemSource {
        let listener = self.clone();
        ProblemSource::new(PROBLEM_LISTEN, move |_| {
            let raised = listener.raised();
            async move { raised }
        })
    }

    pub(super) async fn run(
        self: Arc<Self>,
        keeper: Arc<Keeper>,
        clock: Arc<dyn Clock>,
        address: SocketAddr,
    ) {
        let now: Now = Arc::new(move || clock.now().into());
        let mut changes = keeper.changes();
        let mut serving = JoinSet::new();
        let mut open: Option<String> = None;
        loop {
            changes.borrow_and_update();
            let mut settled = keeper.note_losses().await;
            match keeper.look().await {
                Ok(None) if open.is_none() => self.note(address, Ok(())),
                Ok(Some(current)) if open.as_ref() == Some(&current.id) => {}
                Ok(wanted) => {
                    serving.shutdown().await;
                    let served = match &wanted {
                        Some(current) => serve(&keeper, current, &now, address, &mut serving).await,
                        None => Ok(()),
                    };
                    settled &= served.is_ok();
                    open = wanted.filter(|_| served.is_ok()).map(|current| current.id);
                    self.note(address, served);
                }
                Err(error) => {
                    tracing::warn!(error = %error, "whether anybody may call the panel is not known");
                    settled = false;
                }
            }
            tokio::select! {
                Ok(()) = changes.changed() => {}
                () = keeper.lost() => {}
                Some(ended) = serving.join_next() => {
                    if let Err(error) = ended {
                        tracing::error!(%error, "the port of the cluster was given up; it is opened again");
                    }
                    open = None;
                }
                () = sleep(if settled { RECHECK } else { AGAIN }) => {}
            }
        }
    }

    fn note(&self, address: SocketAddr, served: Result<(), String>) {
        let mut failed = self.failed();
        let former = failed.take();
        *failed = served.err().map(|reason| {
            if former.is_none_or(|former| former.reason != reason) {
                tracing::error!(%address, reason, "the panel cannot listen for its nodes");
            }
            Failed { address, reason }
        });
    }

    fn raised(&self) -> Result<Vec<Raise>> {
        let failed = self.failed();
        let raise = failed.as_ref().map(|Failed { address, reason }| {
            Raise::new(PROBLEM_LISTEN, SECTION, Severity::Critical)
                .params(json!({ "address": address, "reason": reason }))
        });
        raise.into_iter().collect()
    }

    fn failed(&self) -> MutexGuard<'_, Option<Failed>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

async fn serve(
    keeper: &Arc<Keeper>,
    current: &Current,
    now: &Now,
    address: SocketAddr,
    serving: &mut JoinSet<()>,
) -> Result<(), String> {
    let tls = PanelTls::new(&current.authority, now.clone()).map_err(|error| error.to_string())?;
    let port = TcpListener::bind(address)
        .await
        .map_err(|error| error.to_string())?;
    tracing::info!(%address, "the panel listens for its nodes");
    serving.spawn(listen(port, tls, keeper.clone(), Limits::default()));
    Ok(())
}
