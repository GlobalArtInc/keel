use std::cmp::Reverse;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Mutex, MutexGuard, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::{Id, Result};

use super::super::limits::network;
use super::super::password::{hex, random_bytes};
use super::super::session;

const PER_CLIENT: usize = 64;
const PER_WIDE_NETWORK: usize = 256;
const GUESTS: usize = 8192;
const PER_LOGIN: usize = 8;
const PROVIDER_MINUTES: i64 = 10;
const PASSKEY_MINUTES: i64 = 5;
const PROOF_SECONDS: i64 = 30;
const SECRET_LEN: usize = 32;

pub struct Owner {
    pub principal: Id,
    pub session: String,
    pub password: String,
}

pub enum Purpose {
    SignIn,
    Own(Owner),
}

pub struct ProviderFlow {
    pub purpose: Purpose,
    pub method: String,
    pub revision: i64,
    pub nonce: String,
    pub verifier: String,
    pub binder: String,
}

pub struct PasskeyFlow {
    pub purpose: Purpose,
}

pub enum Flow {
    Provider(ProviderFlow),
    Passkey(PasskeyFlow),
}

pub struct Proof {
    pub purpose: Purpose,
    pub method: String,
    pub revision: i64,
    pub issuer: String,
    pub subject: String,
    pub label: Option<String>,
    pub groups: Option<Vec<String>>,
    pub username: Option<String>,
}

pub struct Started {
    pub secret: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Default)]
pub struct Flows {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    serial: u64,
    guests: HashMap<String, Begun<Origin>>,
    owned: HashMap<String, Begun<Id>>,
    proven: HashMap<String, Proven>,
}

struct Begun<W> {
    whose: W,
    flow: Flow,
    serial: u64,
    until: DateTime<Utc>,
}

struct Proven {
    proof: Proof,
    until: DateTime<Utc>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Origin {
    client: Option<IpAddr>,
    wide: Option<IpAddr>,
}

impl Origin {
    fn of(client: Option<IpAddr>) -> Self {
        Self {
            client: client.map(network),
            wide: client.map(wide_network),
        }
    }
}

impl Flow {
    fn owner(&self) -> Option<Id> {
        let purpose = match self {
            Flow::Provider(flow) => &flow.purpose,
            Flow::Passkey(flow) => &flow.purpose,
        };
        match purpose {
            Purpose::SignIn => None,
            Purpose::Own(owner) => Some(owner.principal),
        }
    }

    fn is_of(&self, method: &str) -> bool {
        matches!(self, Flow::Provider(flow) if flow.method == method)
    }
}

impl State {
    fn purge(&mut self, now: DateTime<Utc>) {
        self.guests.retain(|_, begun| begun.until > now);
        self.owned.retain(|_, begun| begun.until > now);
        self.proven.retain(|_, proven| proven.until > now);
    }

    fn make_room_for_guest(&mut self, origin: Origin) {
        evict_oldest(&mut self.guests, PER_CLIENT, |held| {
            held.client == origin.client
        });
        evict_oldest(&mut self.guests, PER_WIDE_NETWORK, |held| {
            held.wide == origin.wide
        });
        if self.guests.len() >= GUESTS
            && let Some(busiest) = self.busiest()
        {
            evict_oldest(&mut self.guests, 1, |held| held.wide == busiest);
        }
    }

    fn busiest(&self) -> Option<Option<IpAddr>> {
        let mut networks: HashMap<Option<IpAddr>, (usize, u64)> = HashMap::new();
        for begun in self.guests.values() {
            let (count, oldest) = networks
                .entry(begun.whose.wide)
                .or_insert((0, begun.serial));
            *count += 1;
            *oldest = begun.serial.min(*oldest);
        }
        networks
            .into_iter()
            .max_by_key(|(_, (count, oldest))| (*count, Reverse(*oldest)))
            .map(|(wide, _)| wide)
    }
}

impl Flows {
    pub fn begin(&self, flow: Flow, client: Option<IpAddr>, now: DateTime<Utc>) -> Result<Started> {
        let bytes = random_bytes(SECRET_LEN)?;
        let (secret, lifetime) = match &flow {
            Flow::Provider(_) => (hex(&bytes), Duration::minutes(PROVIDER_MINUTES)),
            Flow::Passkey(_) => (
                URL_SAFE_NO_PAD.encode(&bytes),
                Duration::minutes(PASSKEY_MINUTES),
            ),
        };
        let key = session::hash(&secret);
        let until = now + lifetime;
        let mut state = self.lock();
        state.purge(now);
        let serial = state.serial;
        state.serial += 1;
        match flow.owner() {
            Some(principal) => {
                evict_oldest(&mut state.owned, PER_LOGIN, |held| *held == principal);
                state.owned.insert(
                    key,
                    Begun {
                        whose: principal,
                        flow,
                        serial,
                        until,
                    },
                );
            }
            None => {
                let origin = Origin::of(client);
                state.make_room_for_guest(origin);
                state.guests.insert(
                    key,
                    Begun {
                        whose: origin,
                        flow,
                        serial,
                        until,
                    },
                );
            }
        }
        Ok(Started {
            secret,
            expires_at: until,
        })
    }

    pub fn take_provider(&self, secret: &str, now: DateTime<Utc>) -> Option<ProviderFlow> {
        match self.take(secret, now)? {
            Flow::Provider(flow) => Some(flow),
            Flow::Passkey(_) => None,
        }
    }

    pub fn take_passkey(&self, secret: &str, now: DateTime<Utc>) -> Option<PasskeyFlow> {
        match self.take(secret, now)? {
            Flow::Passkey(flow) => Some(flow),
            Flow::Provider(_) => None,
        }
    }

    pub fn prove(&self, secret: &str, proof: Proof, now: DateTime<Utc>) {
        let mut state = self.lock();
        state.purge(now);
        state.proven.insert(
            session::hash(secret),
            Proven {
                proof,
                until: now + Duration::seconds(PROOF_SECONDS),
            },
        );
    }

    pub fn proven(&self, secret: &str, now: DateTime<Utc>) -> Option<Proof> {
        let found = self.lock().proven.remove(&session::hash(secret))?;
        (found.until > now).then_some(found.proof)
    }

    pub fn forget_method(&self, method: &str) {
        let mut state = self.lock();
        state.guests.retain(|_, begun| !begun.flow.is_of(method));
        state.owned.retain(|_, begun| !begun.flow.is_of(method));
        state
            .proven
            .retain(|_, proven| proven.proof.method != method);
    }

    fn take(&self, secret: &str, now: DateTime<Utc>) -> Option<Flow> {
        let key = session::hash(secret);
        let mut state = self.lock();
        let guest = state
            .guests
            .remove(&key)
            .map(|begun| (begun.flow, begun.until));
        let owned = state
            .owned
            .remove(&key)
            .map(|begun| (begun.flow, begun.until));
        let (flow, until) = guest.or(owned)?;
        (until > now).then_some(flow)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn evict_oldest<W>(
    entries: &mut HashMap<String, Begun<W>>,
    limit: usize,
    same: impl Fn(&W) -> bool,
) {
    let mut count = 0;
    let mut oldest: Option<(&String, u64)> = None;
    for (key, begun) in entries.iter().filter(|(_, begun)| same(&begun.whose)) {
        count += 1;
        if oldest.is_none_or(|(_, serial)| begun.serial < serial) {
            oldest = Some((key, begun.serial));
        }
    }
    if count < limit {
        return;
    }
    if let Some(key) = oldest.map(|(key, _)| key.clone()) {
        entries.remove(&key);
    }
}

fn wide_network(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            IpAddr::V4(Ipv4Addr::new(a, b, c, 0))
        }
        IpAddr::V6(ip) => {
            let [a, b, c, ..] = ip.segments();
            IpAddr::V6(Ipv6Addr::new(a, b, c, 0, 0, 0, 0, 0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> DateTime<Utc> {
        "2026-12-25T09:00:00Z".parse().expect("an instant")
    }

    fn ip(text: &str) -> Option<IpAddr> {
        Some(text.parse().expect("an address"))
    }

    fn own(principal: Id) -> Purpose {
        Purpose::Own(Owner {
            principal,
            session: "session".to_owned(),
            password: "password".to_owned(),
        })
    }

    fn provider(purpose: Purpose, method: &str) -> Flow {
        Flow::Provider(ProviderFlow {
            purpose,
            method: method.to_owned(),
            revision: 1,
            nonce: "nonce".to_owned(),
            verifier: "verifier".to_owned(),
            binder: "binder".to_owned(),
        })
    }

    fn proof(method: &str) -> Proof {
        Proof {
            purpose: Purpose::SignIn,
            method: method.to_owned(),
            revision: 1,
            issuer: "https://id.example".to_owned(),
            subject: "person-1".to_owned(),
            label: None,
            groups: None,
            username: None,
        }
    }

    fn guest(flows: &Flows, client: &str) -> String {
        flows
            .begin(provider(Purpose::SignIn, "google"), ip(client), start())
            .expect("entropy")
            .secret
    }

    fn kept(flows: &Flows) -> (usize, usize, usize) {
        let state = flows.lock();
        (state.guests.len(), state.owned.len(), state.proven.len())
    }

    #[test]
    fn a_flow_is_taken_once_and_an_expired_one_leaves_with_the_refusal() {
        let flows = Flows::default();
        let begun = flows
            .begin(provider(Purpose::SignIn, "google"), None, start())
            .expect("entropy");
        assert_eq!(begun.secret.len(), SECRET_LEN * 2);
        assert_eq!(begun.expires_at, start() + Duration::minutes(10));
        assert!(!flows.lock().guests.contains_key(&begun.secret));
        let taken = flows
            .take_provider(&begun.secret, start())
            .expect("the flow");
        assert_eq!((taken.method.as_str(), taken.revision), ("google", 1));
        assert!(flows.take_provider(&begun.secret, start()).is_none());
        let passkey = Flow::Passkey(PasskeyFlow {
            purpose: own(Id::generate()),
        });
        let late = flows.begin(passkey, None, start()).expect("entropy");
        assert_eq!(late.secret.len(), 43);
        assert_eq!(late.expires_at, start() + Duration::minutes(5));
        assert_eq!(kept(&flows), (0, 1, 0));
        assert!(flows.take_passkey(&late.secret, late.expires_at).is_none());
        assert_eq!(kept(&flows), (0, 0, 0));
    }

    #[test]
    fn a_flow_asked_for_as_the_other_kind_is_burnt() {
        let flows = Flows::default();
        let secret = guest(&flows, "192.0.2.7");
        assert!(flows.take_passkey(&secret, start()).is_none());
        assert!(flows.take_provider(&secret, start()).is_none());
        assert_eq!(kept(&flows), (0, 0, 0));
    }

    #[test]
    fn a_full_client_evicts_its_own_oldest_flow_and_a_full_login_its_own() {
        let flows = Flows::default();
        let other = guest(&flows, "2001:db8:0:1::1");
        let mine: Vec<String> = (0..=PER_CLIENT)
            .map(|n| guest(&flows, &format!("2001:db8::{n:x}")))
            .collect();
        assert_eq!(kept(&flows).0, PER_CLIENT + 1);
        assert!(flows.take_provider(&mine[0], start()).is_none());
        assert!(flows.take_provider(&mine[1], start()).is_some());
        assert!(flows.take_provider(&other, start()).is_some());
        let (login, neighbour) = (Id::generate(), Id::generate());
        let begin = |principal| {
            flows
                .begin(provider(own(principal), "google"), None, start())
                .expect("entropy")
                .secret
        };
        let theirs = begin(neighbour);
        let first = begin(login);
        for _ in 0..PER_LOGIN {
            begin(login);
        }
        assert_eq!(kept(&flows).1, PER_LOGIN + 1);
        assert!(flows.take_provider(&first, start()).is_none());
        assert!(flows.take_provider(&theirs, start()).is_some());
    }

    #[test]
    fn a_flood_of_one_wide_network_evicts_only_itself() {
        let flows = Flows::default();
        let other = guest(&flows, "2001:db8:1::1");
        let owned = flows
            .begin(provider(own(Id::generate()), "google"), None, start())
            .expect("entropy");
        flows.prove("state", proof("google"), start());
        for n in 0..GUESTS {
            guest(&flows, &format!("2001:db8:0:{n:x}::1"));
        }
        assert_eq!(kept(&flows), (PER_WIDE_NETWORK + 1, 1, 1));
        assert!(flows.take_provider(&other, start()).is_some());
        assert!(flows.take_provider(&owned.secret, start()).is_some());
        assert!(flows.proven("state", start()).is_some());
    }

    #[test]
    fn a_full_store_evicts_the_oldest_flow_of_the_busiest_wide_network() {
        let flows = Flows::default();
        let lone = guest(&flows, "198.51.100.1");
        let busy: Vec<String> = (0..PER_WIDE_NETWORK)
            .map(|n| guest(&flows, &format!("192.0.2.{n}")))
            .collect();
        for n in 0..GUESTS - PER_WIDE_NETWORK - 1 {
            guest(&flows, &format!("10.{}.{}.1", n / 256, n % 256));
        }
        assert_eq!(kept(&flows).0, GUESTS);
        let newest = guest(&flows, "203.0.113.1");
        assert_eq!(kept(&flows).0, GUESTS);
        assert!(flows.take_provider(&busy[0], start()).is_none());
        assert!(flows.take_provider(&busy[1], start()).is_some());
        assert!(flows.take_provider(&lone, start()).is_some());
        assert!(flows.take_provider(&newest, start()).is_some());
    }

    #[test]
    fn a_proof_is_read_once_within_thirty_seconds() {
        let flows = Flows::default();
        flows.prove("state", proof("google"), start());
        let later = start() + Duration::seconds(29);
        assert!(flows.proven("other", later).is_none());
        let found = flows.proven("state", later).expect("the proof");
        assert_eq!(found.subject, "person-1");
        assert!(flows.proven("state", later).is_none());
        flows.prove("state", proof("google"), start());
        assert!(
            flows
                .proven("state", start() + Duration::seconds(30))
                .is_none()
        );
        assert_eq!(kept(&flows), (0, 0, 0));
    }

    #[test]
    fn an_expired_proof_leaves_with_the_next_insertion_of_either_kind() {
        let flows = Flows::default();
        let later = start() + Duration::seconds(30);
        flows.prove("old", proof("google"), start());
        flows.prove("new", proof("google"), later);
        assert_eq!(kept(&flows), (0, 0, 1));
        assert!(flows.proven("new", later).is_some());
        flows.prove("old", proof("google"), start());
        flows
            .begin(provider(Purpose::SignIn, "google"), None, later)
            .expect("entropy");
        assert_eq!(kept(&flows), (1, 0, 0));
    }

    #[test]
    fn a_forgotten_method_takes_its_flows_and_proofs_and_no_others() {
        let flows = Flows::default();
        let gone = guest(&flows, "192.0.2.7");
        let owned = flows
            .begin(provider(own(Id::generate()), "google"), None, start())
            .expect("entropy");
        let stays = flows
            .begin(provider(own(Id::generate()), "github"), None, start())
            .expect("entropy");
        flows.prove("gone", proof("google"), start());
        flows.prove("stays", proof("github"), start());
        flows.forget_method("google");
        assert!(flows.take_provider(&gone, start()).is_none());
        assert!(flows.take_provider(&owned.secret, start()).is_none());
        assert!(flows.proven("gone", start()).is_none());
        assert!(flows.take_provider(&stays.secret, start()).is_some());
        assert!(flows.proven("stays", start()).is_some());
    }

    #[test]
    fn a_wide_network_is_a_slash_24_or_a_slash_48() {
        let wide = |text: &str| wide_network(text.parse().expect("an address")).to_string();
        assert_eq!(wide("192.0.2.7"), "192.0.2.0");
        assert_eq!(wide("::ffff:192.0.2.7"), "192.0.2.0");
        assert_eq!(wide("2001:db8:1:2:3::4"), "2001:db8:1::");
    }
}
