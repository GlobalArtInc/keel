use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Mutex, MutexGuard, PoisonError};

use keel_sdk::async_trait::async_trait;
use keel_sdk::chrono::{DateTime, Duration, Utc};
use keel_sdk::serde_json::Value;
use keel_sdk::system::CallExt;
use keel_sdk::types::Level;
use keel_sdk::{Call, Clock, Guard, KeelError, Result};

use super::policy::{SETTING_RATE_GUEST_PER_MINUTE, lockout_policy};

pub const GUEST_PER_MINUTE: u32 = 30;
pub const LOCKOUT_THRESHOLD: u32 = 5;
pub const LOCKOUT_MINUTES: i64 = 15;

const PROVIDER_FUNCTIONS: &str = "auth.provider.";
const PASSKEY_FUNCTIONS: [&str; 2] = ["auth.passkey.challenge", "auth.passkey.verify"];
const IDENTITY_FUNCTIONS: [&str; 2] = ["auth.identity.link", "auth.identity.confirm"];

#[derive(Default)]
pub struct RateLimit {
    buckets: Mutex<HashMap<IpAddr, Bucket>>,
}

struct Bucket {
    tokens: u32,
    refill_at: DateTime<Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockoutPolicy {
    pub threshold: u32,
    pub window: Duration,
}

impl RateLimit {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.buckets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn exhausted(&self, ip: IpAddr, now: DateTime<Utc>) -> bool {
        self.buckets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&network(ip))
            .is_some_and(|bucket| bucket.refill_at > now && bucket.tokens == 0)
    }

    pub fn admit(&self, ip: IpAddr, now: DateTime<Utc>, limit: u32) -> bool {
        let mut buckets = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        buckets.retain(|_, bucket| bucket.refill_at > now);
        let bucket = buckets.entry(network(ip)).or_insert(Bucket {
            tokens: limit,
            refill_at: now + Duration::minutes(1),
        });
        if bucket.tokens == 0 {
            return false;
        }
        bucket.tokens -= 1;
        true
    }
}

fn counted(function: &str, level: Level) -> bool {
    level == Level::Guest
        || function.starts_with(PROVIDER_FUNCTIONS)
        || PASSKEY_FUNCTIONS.contains(&function)
        || IDENTITY_FUNCTIONS.contains(&function)
}

#[async_trait]
impl Guard for RateLimit {
    async fn check(&self, function: &str, call: &Call<Value>) -> Result<()> {
        if !counted(function, call.principal().level) {
            return Ok(());
        }
        let Some(ip) = call.client().and_then(|client| client.ip) else {
            return Ok(());
        };
        let now = call.require::<dyn Clock>()?.now();
        let limit = call.setting::<u32>(SETTING_RATE_GUEST_PER_MINUTE).await?;
        if self.admit(ip, now, limit) {
            Ok(())
        } else {
            Err(KeelError::rate_limited("auth.error.rate_limited"))
        }
    }
}

#[derive(Default)]
pub struct Lockout {
    counts: Mutex<Counts>,
}

#[derive(Default)]
struct Counts {
    failures: HashMap<Pair, Failures>,
    held: HashMap<Pair, u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Pair {
    login: String,
    ip: Option<IpAddr>,
}

struct Failures {
    count: u32,
    until: DateTime<Utc>,
}

#[must_use]
pub struct Attempt<'a> {
    lockout: &'a Lockout,
    pair: Pair,
    now: DateTime<Utc>,
    policy: LockoutPolicy,
}

impl Attempt<'_> {
    pub fn failed(self) {
        let Pair { login, ip } = &self.pair;
        self.lockout.failed(login, *ip, self.now, self.policy);
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        let mut counts = self.lockout.counts();
        if let Some(held) = counts.held.get_mut(&self.pair) {
            *held = held.saturating_sub(1);
            if *held == 0 {
                counts.held.remove(&self.pair);
            }
        }
    }
}

impl LockoutPolicy {
    pub fn new(threshold: u32, minutes: i64) -> Self {
        Self {
            threshold,
            window: Duration::minutes(minutes),
        }
    }
}

impl Default for LockoutPolicy {
    fn default() -> Self {
        Self::new(LOCKOUT_THRESHOLD, LOCKOUT_MINUTES)
    }
}

impl Lockout {
    pub fn new() -> Self {
        Self::default()
    }

    fn counts(&self) -> MutexGuard<'_, Counts> {
        self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn len(&self) -> usize {
        self.counts().failures.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn locked(
        &self,
        login: &str,
        ip: Option<IpAddr>,
        now: DateTime<Utc>,
        policy: LockoutPolicy,
    ) -> bool {
        let mut counts = self.counts();
        counts.failures.retain(|_, failures| failures.until > now);
        counts
            .failures
            .get(&pair(login, ip))
            .is_some_and(|failures| failures.count >= policy.threshold)
    }

    pub fn failed(
        &self,
        login: &str,
        ip: Option<IpAddr>,
        now: DateTime<Utc>,
        policy: LockoutPolicy,
    ) {
        let mut counts = self.counts();
        counts.failures.retain(|_, failures| failures.until > now);
        let failures = counts.failures.entry(pair(login, ip)).or_insert(Failures {
            count: 0,
            until: now + policy.window,
        });
        failures.count += 1;
        if failures.count >= policy.threshold {
            failures.until = now + policy.window;
        }
    }

    pub async fn check<P>(
        &self,
        call: &Call<P>,
        login: &str,
        ip: Option<IpAddr>,
        now: DateTime<Utc>,
    ) -> Result<LockoutPolicy> {
        let policy = lockout_policy(call).await?;
        if self.locked(login, ip, now, policy) {
            return Err(locked());
        }
        Ok(policy)
    }

    pub fn hold(
        &self,
        login: &str,
        ip: Option<IpAddr>,
        now: DateTime<Utc>,
        policy: LockoutPolicy,
    ) -> Option<Attempt<'_>> {
        let pair = pair(login, ip);
        let mut counts = self.counts();
        counts.failures.retain(|_, failures| failures.until > now);
        let failed = counts
            .failures
            .get(&pair)
            .map_or(0, |failures| failures.count);
        let held = counts.held.get(&pair).copied().unwrap_or_default();
        if failed.saturating_add(held) >= policy.threshold.max(1) {
            return None;
        }
        *counts.held.entry(pair.clone()).or_default() += 1;
        Some(Attempt {
            lockout: self,
            pair,
            now,
            policy,
        })
    }

    pub async fn attempt<P>(
        &self,
        call: &Call<P>,
        login: &str,
        ip: Option<IpAddr>,
        now: DateTime<Utc>,
    ) -> Result<Attempt<'_>> {
        let policy = lockout_policy(call).await?;
        self.hold(login, ip, now, policy).ok_or_else(locked)
    }

    pub fn succeeded(&self, login: &str, ip: Option<IpAddr>) {
        self.counts().failures.remove(&pair(login, ip));
    }

    pub fn unlock(&self, login: &str) -> usize {
        let mut counts = self.counts();
        let before = counts.failures.len();
        counts.failures.retain(|pair, _| pair.login != login);
        before - counts.failures.len()
    }
}

fn pair(login: &str, ip: Option<IpAddr>) -> Pair {
    Pair {
        login: login.to_owned(),
        ip: ip.map(|ip| ip.to_canonical()),
    }
}

pub fn locked() -> KeelError {
    KeelError::forbidden("auth.error.locked")
}

pub fn network(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V4(ip) => IpAddr::V4(ip),
        IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from_bits(ip.to_bits() & (u128::MAX << 64))),
    }
}

pub fn wide_network(ip: IpAddr) -> IpAddr {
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

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().expect("an instant")
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    #[test]
    fn a_bucket_holds_the_limit_per_minute_and_leaves_once_idle() {
        let limit = RateLimit::new();
        let start = at("2026-09-13T10:00:00Z");
        let local = ip("127.0.0.1");
        let other = ip("10.1.1.1");
        assert!(limit.is_empty());
        for _ in 0..3 {
            assert!(limit.admit(local, start, 3));
        }
        assert!(!limit.admit(local, start + Duration::seconds(59), 3));
        assert!(limit.admit(other, start + Duration::seconds(59), 3));
        assert!(limit.admit(ip("::ffff:10.1.1.1"), start + Duration::seconds(59), 3));
        assert_eq!(limit.len(), 2);
        assert!(limit.admit(local, start + Duration::minutes(1), 3));
        assert_eq!(limit.len(), 2);
        assert!(limit.admit(local, start + Duration::minutes(2), 3));
        assert_eq!(limit.len(), 1);
    }

    #[test]
    fn a_bucket_reads_exhausted_once_spent_without_spending_and_until_it_refills() {
        let limit = RateLimit::new();
        let start = at("2026-09-13T10:00:00Z");
        let local = ip("127.0.0.1");
        assert!(!limit.exhausted(local, start));
        assert!(limit.is_empty());
        assert!(limit.admit(local, start, 2));
        assert!(!limit.exhausted(local, start));
        assert!(limit.admit(local, start, 2));
        assert!(limit.exhausted(local, start));
        assert!(limit.exhausted(ip("::ffff:127.0.0.1"), start + Duration::seconds(59)));
        assert!(!limit.exhausted(ip("10.1.1.1"), start));
        assert!(!limit.exhausted(local, start + Duration::minutes(1)));
        assert!(!limit.admit(local, start + Duration::seconds(30), 2));
        assert!(limit.exhausted(local, start + Duration::seconds(30)));
    }

    #[test]
    fn two_addresses_of_one_slash_64_share_a_bucket_and_another_network_has_its_own() {
        let limit = RateLimit::new();
        let now = at("2026-09-13T10:00:00Z");
        assert!(limit.admit(ip("2001:db8:1:2::1"), now, 2));
        assert!(limit.admit(ip("2001:db8:1:2:ffff::9"), now, 2));
        assert!(!limit.admit(ip("2001:db8:1:2::3"), now, 2));
        assert!(limit.exhausted(ip("2001:db8:1:2::4"), now));
        assert!(!limit.exhausted(ip("2001:db8:1:3::1"), now));
        assert!(limit.admit(ip("2001:db8:1:3::1"), now, 2));
        assert_eq!(limit.len(), 2);
    }

    #[test]
    fn a_guest_is_counted_everywhere_and_a_signed_in_caller_only_where_a_person_is_proven() {
        for function in [
            "auth.provider.begin",
            "auth.passkey.challenge",
            "auth.passkey.verify",
            "auth.identity.link",
            "auth.identity.confirm",
        ] {
            assert!(counted(function, Level::Guest), "{function}");
            assert!(counted(function, Level::User), "{function}");
            assert!(counted(function, Level::Owner), "{function}");
        }
        for function in [
            "auth.login",
            "auth.passkey.verify.more",
            "auth.providers",
            "auth.identity.overview",
        ] {
            assert!(counted(function, Level::Guest), "{function}");
            assert!(!counted(function, Level::Service), "{function}");
            assert!(!counted(function, Level::User), "{function}");
        }
    }

    #[test]
    fn five_failures_lock_a_pair_for_the_window_and_the_pair_alone() {
        let lockout = Lockout::new();
        let policy = LockoutPolicy::default();
        assert_eq!(policy, LockoutPolicy::new(5, 15));
        let start = at("2026-09-13T10:00:00Z");
        let attacker = Some(ip("10.1.1.1"));
        let victim = Some(ip("127.0.0.1"));
        for _ in 0..4 {
            lockout.failed("a1", attacker, start, policy);
            assert!(!lockout.locked("a1", attacker, start, policy));
        }
        lockout.failed("a1", attacker, start + Duration::minutes(10), policy);
        assert!(lockout.locked("a1", attacker, start + Duration::minutes(10), policy));
        assert!(lockout.locked(
            "a1",
            Some(ip("::ffff:10.1.1.1")),
            start + Duration::minutes(24),
            policy
        ));
        assert!(!lockout.locked("a1", victim, start + Duration::minutes(10), policy));
        assert!(!lockout.locked("a2", attacker, start + Duration::minutes(10), policy));
        assert!(!lockout.locked("a1", attacker, start + Duration::minutes(25), policy));
        assert_eq!(lockout.len(), 0);
        let stricter = LockoutPolicy::new(3, 15);
        lockout.failed("a1", attacker, start, stricter);
        lockout.failed("a1", attacker, start, stricter);
        assert!(!lockout.locked("a1", attacker, start, stricter));
        lockout.failed("a1", attacker, start, stricter);
        assert!(lockout.locked("a1", attacker, start, stricter));
        assert!(!lockout.locked("a1", attacker, start, policy));
    }

    #[test]
    fn a_success_clears_the_pair_and_unlock_clears_every_pair_of_the_login() {
        let lockout = Lockout::new();
        let policy = LockoutPolicy::new(2, 15);
        let now = at("2026-09-13T10:00:00Z");
        lockout.failed("a1", Some(ip("10.1.1.1")), now, policy);
        lockout.failed("a1", Some(ip("10.1.1.2")), now, policy);
        lockout.failed("a1", None, now, policy);
        lockout.failed("nobody", Some(ip("10.1.1.1")), now, policy);
        assert_eq!(lockout.len(), 4);
        lockout.succeeded("a1", Some(ip("10.1.1.2")));
        assert_eq!(lockout.len(), 3);
        assert_eq!(lockout.unlock("a1"), 2);
        assert_eq!(lockout.len(), 1);
        assert_eq!(lockout.unlock("a1"), 0);
        assert!(!lockout.is_empty());
        assert_eq!(locked().key(), "auth.error.locked");
    }

    #[test]
    fn attempts_under_way_count_with_the_failures_and_leave_nothing_behind() {
        let lockout = Lockout::new();
        let policy = LockoutPolicy::new(2, 15);
        let now = at("2026-09-13T10:00:00Z");
        let hold = || lockout.hold("a1", None, now, policy);
        let first = hold().expect("a place");
        let second = hold().expect("a place");
        assert!(hold().is_none());
        assert!(lockout.hold("a2", None, now, policy).is_some());
        assert!(!lockout.locked("a1", None, now, policy));
        drop(second);
        hold().expect("the place is free again").failed();
        assert_eq!(lockout.len(), 1);
        assert!(hold().is_none());
        drop(first);
        hold().expect("one failure leaves one place").failed();
        assert!(hold().is_none());
        assert!(lockout.locked("a1", None, now, policy));
        assert!(lockout.counts().held.is_empty());
        let unset = LockoutPolicy::new(0, 15);
        assert!(lockout.hold("a2", None, now, unset).is_some());
    }

    #[test]
    fn a_network_is_an_ipv4_address_itself_and_the_slash_64_of_an_ipv6_address() {
        assert_eq!(network(ip("192.0.2.7")), ip("192.0.2.7"));
        assert_eq!(network(ip("::ffff:192.0.2.7")), ip("192.0.2.7"));
        assert_eq!(network(ip("2001:db8:1:2:3:4:5:6")), ip("2001:db8:1:2::"));
    }

    #[test]
    fn a_wide_network_is_a_slash_24_or_a_slash_48() {
        let wide = |text: &str| wide_network(text.parse().expect("an address")).to_string();
        assert_eq!(wide("192.0.2.7"), "192.0.2.0");
        assert_eq!(wide("::ffff:192.0.2.7"), "192.0.2.0");
        assert_eq!(wide("2001:db8:1:2:3::4"), "2001:db8:1::");
    }
}
