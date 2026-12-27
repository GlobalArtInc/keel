use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use keel_types::net;
use reqwest::dns::{self, Addrs, Resolve, Resolving};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout, timeout_at};

use crate::fault::Fault;

pub(crate) const CONNECT: Duration = Duration::from_secs(10);

pub(crate) type LookUp =
    Arc<dyn Fn(String) -> BoxFuture<'static, io::Result<Vec<IpAddr>>> + Send + Sync>;

pub(crate) fn of_the_system() -> LookUp {
    Arc::new(|name| Box::pin(look_up(name)))
}

async fn look_up(name: String) -> io::Result<Vec<IpAddr>> {
    let found = tokio::net::lookup_host((name, 0)).await?;
    Ok(found.map(|place| place.ip()).collect())
}

#[derive(Clone)]
pub(crate) struct Network {
    look_up: LookUp,
    plain: bool,
}

impl Network {
    pub(crate) fn new(look_up: LookUp, plain: bool) -> Self {
        Self { look_up, plain }
    }

    pub(crate) fn admits(&self, places: &[IpAddr]) -> Result<(), Fault> {
        if places
            .iter()
            .any(|place| net::is_closed(*place) && !net::is_loopback(*place))
        {
            return Err(Fault::Forbidden);
        }
        if self.plain && !places.iter().all(|place| net::is_inside(*place)) {
            return Err(Fault::Plain);
        }
        Ok(())
    }

    async fn places(&self, name: &str) -> Result<Vec<IpAddr>, Fault> {
        let places = (self.look_up)(name.to_owned())
            .await
            .map_err(|_| Fault::Unknown)?;
        if places.is_empty() {
            return Err(Fault::Unknown);
        }
        self.admits(&places)?;
        Ok(places)
    }

    pub(crate) async fn reach(
        &self,
        literal: Option<IpAddr>,
        name: &str,
        port: u16,
        span: Duration,
    ) -> Result<(), Fault> {
        let end = Instant::now() + span;
        let places = match literal {
            Some(place) => {
                self.admits(&[place])?;
                vec![place]
            }
            None => timeout_at(end, self.places(name))
                .await
                .unwrap_or(Err(Fault::Unreachable))?,
        };
        let count = u32::try_from(places.len()).unwrap_or(u32::MAX);
        for (waiting, place) in (1..=count).rev().zip(places) {
            let share = end.saturating_duration_since(Instant::now()) / waiting;
            let connecting = TcpStream::connect(SocketAddr::new(place, port));
            if matches!(timeout(share, connecting).await, Ok(Ok(_))) {
                return Ok(());
            }
        }
        Err(Fault::Unreachable)
    }
}

impl Resolve for Network {
    fn resolve(&self, name: dns::Name) -> Resolving {
        let network = self.clone();
        Box::pin(async move {
            let places = network.places(name.as_str()).await.map_err(Barred)?;
            let places: Addrs = Box::new(places.into_iter().map(|place| SocketAddr::new(place, 0)));
            Ok(places)
        })
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct Barred(pub Fault);
