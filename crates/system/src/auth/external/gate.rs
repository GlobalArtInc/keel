use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};

use keel_sdk::Id;

use super::super::limits::{network, wide_network};

pub const PER_METHOD: usize = 8;
pub const PER_CLIENT: usize = 2;
const PER_WIDE_NETWORK: usize = 4;
const PER_LOGIN: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Place {
    Method(String),
    Client(IpAddr),
    WideNetwork(IpAddr),
    Login(Id),
}

impl Place {
    const fn limit(&self) -> usize {
        match self {
            Place::Method(_) => PER_METHOD,
            Place::Client(_) => PER_CLIENT,
            Place::WideNetwork(_) => PER_WIDE_NETWORK,
            Place::Login(_) => PER_LOGIN,
        }
    }
}

#[derive(Default)]
pub struct Gate {
    taken: Mutex<HashMap<Place, usize>>,
}

pub struct Pass {
    gate: Arc<Gate>,
    places: Vec<Place>,
}

impl Gate {
    pub fn enter(
        self: &Arc<Self>,
        method: &str,
        client: Option<IpAddr>,
        principal: Option<Id>,
    ) -> Option<Pass> {
        let places: Vec<Place> = [
            Some(Place::Method(method.to_owned())),
            client.map(|ip| Place::Client(network(ip))),
            client.map(|ip| Place::WideNetwork(wide_network(ip))),
            principal.map(Place::Login),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        let full = places
            .iter()
            .any(|place| taken.get(place).copied().unwrap_or_default() >= place.limit());
        if full {
            return None;
        }
        for place in &places {
            *taken.entry(place.clone()).or_default() += 1;
        }
        Some(Pass {
            gate: Arc::clone(self),
            places,
        })
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        let mut taken = self
            .gate
            .taken
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for place in &self.places {
            if let Some(count) = taken.get_mut(place) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    taken.remove(place);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    fn held(gate: &Gate) -> usize {
        gate.taken
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    #[test]
    fn a_full_method_leaves_the_others_free_and_a_dropped_pass_returns_its_place() {
        let gate = Arc::new(Gate::default());
        let mut passes: Vec<Pass> = (0..PER_METHOD)
            .map(|n| {
                gate.enter("slow", Some(ip(&format!("10.0.{n}.1"))), None)
                    .expect("a place")
            })
            .collect();
        assert!(gate.enter("slow", None, None).is_none());
        assert!(gate.enter("quick", None, None).is_some());
        passes.pop();
        assert!(gate.enter("slow", None, None).is_some());
        passes.clear();
        assert_eq!(held(&gate), 0);
    }

    #[test]
    fn a_client_network_and_a_login_hold_two_places_and_a_refusal_takes_none() {
        let gate = Arc::new(Gate::default());
        let login = Id::generate();
        let first = gate.enter("one", Some(ip("2001:db8::1")), Some(login));
        let second = gate.enter("two", Some(ip("2001:db8::2")), Some(login));
        assert!(first.is_some() && second.is_some());
        let before = held(&gate);
        assert!(
            gate.enter("three", Some(ip("2001:db8::3")), None).is_none(),
            "the /64 is full"
        );
        assert!(
            gate.enter("three", Some(ip("192.0.2.1")), Some(login))
                .is_none(),
            "the login is full"
        );
        assert_eq!(held(&gate), before);
        assert!(
            gate.enter("three", Some(ip("2001:db8:0:1::1")), Some(Id::generate()))
                .is_some()
        );
        drop((first, second));
        assert_eq!(held(&gate), 0);
    }

    #[test]
    fn one_wide_network_takes_half_of_a_method_and_leaves_the_rest_to_others() {
        let gate = Arc::new(Gate::default());
        let enter = |client: &str| gate.enter("slow", Some(ip(client)), None);
        for clients in [
            [
                "192.0.2.1",
                "192.0.2.2",
                "192.0.2.3",
                "192.0.2.4",
                "192.0.2.5",
            ],
            [
                "2001:db8:1:1::1",
                "2001:db8:1:2::1",
                "2001:db8:1:3::1",
                "2001:db8:1:4::1",
                "2001:db8:1:5::1",
            ],
        ] {
            let [taken @ .., late] = clients;
            let held = taken.map(enter);
            assert!(held.iter().all(Option::is_some), "{taken:?}");
            assert!(enter(late).is_none(), "{late}");
            assert!(enter("198.51.100.1").is_some());
        }
    }

    #[keel_testkit::tokio::test]
    async fn a_cancelled_future_returns_its_place() {
        use std::time::Duration;

        use keel_testkit::tokio::time::timeout;

        let gate = Arc::new(Gate::default());
        let exchange = async {
            let _pass = gate.enter("slow", None, None).expect("a place");
            std::future::pending::<()>().await;
        };
        assert!(timeout(Duration::from_millis(10), exchange).await.is_err());
        assert_eq!(held(&gate), 0);
    }
}
