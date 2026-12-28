use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;

use super::{Limits, Shown};
use crate::pki::Fingerprint;

const NETWORK: u128 = u128::MAX << 64;

pub(super) struct Crowd<T> {
    next: u64,
    held: BTreeMap<u64, (T, oneshot::Sender<()>)>,
}

impl<T> Crowd<T> {
    fn count(&self, among: impl Fn(&T) -> bool) -> usize {
        self.held.values().filter(|(who, _)| among(who)).count()
    }

    fn evict_oldest(&mut self, among: impl Fn(&T) -> bool) -> bool {
        let oldest = self
            .held
            .iter()
            .find_map(|(number, (who, _))| among(who).then_some(*number));
        oldest.is_some_and(|number| self.held.remove(&number).is_some())
    }
}

pub(super) type Evicted = oneshot::Receiver<()>;

pub(super) struct Places<T>(Arc<Mutex<Crowd<T>>>);

impl<T> Places<T> {
    pub(super) fn new() -> Self {
        Self(Arc::new(Mutex::new(Crowd {
            next: 0,
            held: BTreeMap::new(),
        })))
    }

    pub(super) fn enter(
        &self,
        admit: impl FnOnce(&mut Crowd<T>) -> Option<T>,
    ) -> Option<(Place<T>, Evicted)> {
        let mut crowd = lock(&self.0);
        let who = admit(&mut crowd)?;
        let (evict, evicted) = oneshot::channel();
        let number = crowd.next;
        crowd.next += 1;
        crowd.held.insert(number, (who, evict));
        let crowd = self.0.clone();
        Some((Place { number, crowd }, evicted))
    }
}

pub(super) struct Place<T> {
    number: u64,
    crowd: Arc<Mutex<Crowd<T>>>,
}

impl<T> Drop for Place<T> {
    fn drop(&mut self) {
        lock(&self.crowd).held.remove(&self.number);
    }
}

fn lock<T>(crowd: &Mutex<Crowd<T>>) -> MutexGuard<'_, Crowd<T>> {
    crowd.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct Door {
    network: IpAddr,
    reserved: bool,
}

pub(super) fn door(crowd: &mut Crowd<Door>, address: IpAddr, known: bool, limits: &Limits) -> Door {
    let network = network(address);
    if crowd.count(|door| door.network == network) >= limits.handshakes_of_network {
        crowd.evict_oldest(|door| door.network == network);
    }
    let reserved = known && crowd.count(|door| door.reserved) < limits.handshakes_of_known;
    if !reserved && crowd.count(|door| !door.reserved) >= limits.handshakes {
        crowd.evict_oldest(|door| !door.reserved);
    }
    Door { network, reserved }
}

fn network(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(address) => IpAddr::V6(Ipv6Addr::from_bits(address.to_bits() & NETWORK)),
        address => address,
    }
}

pub(super) struct Newcomer {
    network: IpAddr,
    waits: Option<Fingerprint>,
}

pub(super) fn newcomer(
    crowd: &mut Crowd<Newcomer>,
    address: IpAddr,
    limits: &Limits,
) -> Option<Newcomer> {
    let network = network(address);
    let silent = |other: &Newcomer| other.waits.is_none();
    let neighbour = |other: &Newcomer| silent(other) && other.network == network;
    let room = crowd.count(neighbour) < limits.enrolments_of_network
        && crowd.count(|_| true) < limits.enrolments;
    (room || crowd.evict_oldest(neighbour) || crowd.evict_oldest(silent)).then_some(Newcomer {
        network,
        waits: None,
    })
}

impl Place<Newcomer> {
    pub(super) fn waits(&self, key: Fingerprint) {
        let mut crowd = lock(&self.crowd);
        crowd
            .held
            .retain(|number, (who, _)| *number == self.number || who.waits != Some(key));
        if let Some((who, _)) = crowd.held.get_mut(&self.number) {
            who.waits = Some(key);
        }
    }
}

pub(super) struct Guest {
    node: String,
    certificate: Fingerprint,
    greeted: bool,
}

impl Guest {
    fn shows(&self, node: &str, certificate: Fingerprint) -> bool {
        self.node == node && self.certificate == certificate
    }
}

pub(super) fn guest(crowd: &mut Crowd<Guest>, shown: &Shown, limits: &Limits) -> Guest {
    let same = |other: &Guest| !other.greeted && other.shows(&shown.node, shown.fingerprint);
    if crowd.count(same) >= limits.guests_of_certificate {
        crowd.evict_oldest(same);
    }
    Guest {
        node: shown.node.clone(),
        certificate: shown.fingerprint,
        greeted: false,
    }
}

impl Place<Guest> {
    pub(super) fn takes_turn(&self, shown: &Shown) -> bool {
        let mut crowd = lock(&self.crowd);
        if crowd.count(|other| other.greeted && other.shows(&shown.node, shown.fingerprint)) > 0 {
            return false;
        }
        let Some((guest, _)) = crowd.held.get_mut(&self.number) else {
            return false;
        };
        guest.greeted = true;
        true
    }

    pub(super) fn gives_turn_up(&self) {
        if let Some((guest, _)) = lock(&self.crowd).held.get_mut(&self.number) {
            guest.greeted = false;
        }
    }
}
