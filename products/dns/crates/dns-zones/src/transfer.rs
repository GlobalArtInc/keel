use std::net::IpAddr;
use std::str::FromStr;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::sdk::tokio::time::Instant;
use keel_system::cron::api::{CronJob, JobRun, JobRunExt};
use sha2::{Digest, Sha256};

use crate::DROP_IN_PREFIX;
use crate::bind::BindProvider;
use crate::changes::first_serial;
use crate::config::DnsConfig;

pub(crate) const TICK: &str = "dns.secondary.tick";
pub(crate) const EVERY_MINUTE: &str = "* * * * *";

const BUDGET: Duration = Duration::from_secs(50);
const KEY_PREFIX: &str = "keel-";
const KEY_ID_LEN: usize = 26;
const STALE: &str = "SELECT id FROM dns_zone WHERE state = 'active' AND NOT suspended \
     AND transfer_digest IS DISTINCT FROM $1 ORDER BY name";
const REAPPLY: &str = "UPDATE dns_zone SET serial = GREATEST(serial + 1, $2), \
     changed_in = pg_current_xact_id(), state = 'pending', updated_at = $3 \
     WHERE id = $1 AND state = 'active' AND NOT suspended \
     AND transfer_digest IS DISTINCT FROM $4 RETURNING id";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct KeyName(String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InvalidKeyName;

impl KeyName {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn file(&self) -> String {
        format!("{DROP_IN_PREFIX}key-{}.conf", &self.0[KEY_PREFIX.len()..])
    }
}

impl From<Id> for KeyName {
    fn from(id: Id) -> Self {
        Self(format!(
            "{KEY_PREFIX}{}",
            id.to_string().to_ascii_lowercase()
        ))
    }
}

impl FromStr for KeyName {
    type Err = InvalidKeyName;

    fn from_str(text: &str) -> std::result::Result<Self, InvalidKeyName> {
        let id = text.strip_prefix(KEY_PREFIX).ok_or(InvalidKeyName)?;
        let plain = id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase());
        if id.len() == KEY_ID_LEN && plain {
            Ok(Self(text.to_owned()))
        } else {
            Err(InvalidKeyName)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Transfers {
    nameservers: Vec<String>,
    keys: Vec<KeyName>,
    notify: Vec<(IpAddr, KeyName)>,
}

impl Transfers {
    pub(crate) fn current(config: &DnsConfig) -> Self {
        Self {
            nameservers: vec![config.nameserver.clone()],
            keys: Vec::new(),
            notify: Vec::new(),
        }
    }

    pub(crate) fn nameservers(&self) -> &[String] {
        &self.nameservers
    }

    pub(crate) fn keys(&self) -> Vec<&str> {
        self.keys.iter().map(KeyName::as_str).collect()
    }

    pub(crate) fn notify(&self) -> Vec<Value> {
        self.notify
            .iter()
            .map(|(address, key)| json!({ "address": address.to_string(), "key": key.as_str() }))
            .collect()
    }

    pub(crate) fn key_files(&self, config: &DnsConfig) -> Vec<String> {
        self.keys
            .iter()
            .map(|key| config.include_path(&key.file()))
            .collect()
    }

    pub(crate) fn digest(&self) -> String {
        let mut hasher = Sha256::new();
        let mut line = |words: &[&str]| {
            hasher.update(words.join(" ").as_bytes());
            hasher.update(b"\n");
        };
        for nameserver in &self.nameservers {
            line(&["nameserver", nameserver]);
        }
        for key in &self.keys {
            line(&["key", key.as_str()]);
        }
        for (address, key) in &self.notify {
            line(&["notify", &address.to_string(), key.as_str()]);
        }
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

pub(crate) fn tick(bind: Arc<BindProvider>) -> CronJob {
    CronJob::new(TICK, EVERY_MINUTE, move |run| {
        let bind = Arc::clone(&bind);
        async move { reapply(&bind, &run).await }
    })
}

async fn reapply(bind: &BindProvider, run: &JobRun) -> Result<()> {
    let started = Instant::now();
    let digest = bind.transfers()?.digest();
    let db = run.db();
    let now = run.scheduled_at();
    let request = run.request_id();
    let stale = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            STALE,
            [digest.as_str().into()],
        ))
        .await?;
    let mut failed = None;
    for row in stale {
        if started.elapsed() >= BUDGET {
            break;
        }
        let id: String = row.try_get("", "id")?;
        let bumped = db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                REAPPLY,
                [
                    id.as_str().into(),
                    first_serial(now).into(),
                    now.into(),
                    digest.as_str().into(),
                ],
            ))
            .await?;
        if bumped.is_none() {
            continue;
        }
        if let Err(error) = bind.reapply(&db, &request, &id).await {
            failed.get_or_insert(error);
        }
    }
    failed.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_name_is_keel_and_the_id_in_lower_case_and_nothing_else_parses() {
        let id: Id = "01J9Q3W6B1R8N5X2K4T7M0V9Z3".parse().expect("an id");
        let key = KeyName::from(id);
        assert_eq!(key.as_str(), "keel-01j9q3w6b1r8n5x2k4t7m0v9z3");
        assert_eq!(key.file(), "keel-dns-key-01j9q3w6b1r8n5x2k4t7m0v9z3.conf");
        assert_eq!(key.as_str().parse::<KeyName>(), Ok(key));
        for bad in [
            "",
            "keel-",
            "keel-01J9Q3W6B1R8N5X2K4T7M0V9Z3",
            "keel-01j9q3w6b1r8n5x2k4t7m0v9z",
            "keel-01j9q3w6b1r8n5x2k4t7m0v9z33",
            "kepl-01j9q3w6b1r8n5x2k4t7m0v9z3",
            " keel-01j9q3w6b1r8n5x2k4t7m0v9z3",
            "keel-01j9q3w6b1r8n5x2k4t7m0v9\"3",
            "keel-01j9q3w6b1r8n5x2k4t7m0v;}3",
            "keel-01j9q3w6b1r8n5x2k4t7m0v9\n3",
            "keel-01j9q3w6b1r8n5x2k4t7m0v9zé",
        ] {
            assert_eq!(bad.parse::<KeyName>(), Err(InvalidKeyName), "{bad:?}");
        }
    }

    #[test]
    fn an_installation_without_secondaries_lists_its_nameserver_and_digests_it_alone() {
        let config = DnsConfig {
            nameserver: "ns1.example.net".to_owned(),
            ..DnsConfig::default()
        };
        let transfers = Transfers::current(&config);
        assert_eq!(transfers.nameservers(), ["ns1.example.net"]);
        assert!(transfers.keys().is_empty());
        assert!(transfers.notify().is_empty());
        assert!(transfers.key_files(&config).is_empty());
        let digest = transfers.digest();
        assert_eq!(digest.len(), 64);
        assert!(
            digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        assert_eq!(Transfers::current(&config).digest(), digest);
        let moved = DnsConfig {
            nameserver: "ns2.example.net".to_owned(),
            ..config
        };
        assert_ne!(Transfers::current(&moved).digest(), digest);
    }
}
