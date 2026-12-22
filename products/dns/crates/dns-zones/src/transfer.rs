use std::str::FromStr;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono;
use keel::sdk::sea_orm::{ConnectionTrait, DbBackend, Statement};
use keel::sdk::tokio::time::Instant;
use keel_system::cron::api::{CronJob, JobRun, JobRunExt};
use sha2::{Digest, Sha256};

use crate::DROP_IN_PREFIX;
use crate::bind::{
    BindProvider, INCLUDE_TEMPLATE, INCLUDE_TEXT, Reapplied, Taken, ZONE_TEMPLATE, ZONE_TEXT,
};
use crate::changes::first_serial;
use crate::config::DnsConfig;
use crate::secondary::{self, Server};
use crate::tsig::hex;

pub(crate) const TICK: &str = "dns.secondary.tick";
pub(crate) const EVERY_MINUTE: &str = "* * * * *";

const BUDGET: Duration = Duration::from_secs(50);
const LEFT_PENDING: chrono::Duration = chrono::Duration::minutes(2);
const KEY_PREFIX: &str = "keel-";
const KEY_ID_LEN: usize = 26;
const TAKEN: &str = "SELECT id, state FROM dns_zone WHERE NOT suspended \
     AND ((state = 'pending' AND updated_at < $2) \
     OR (state = 'active' AND (transfer_digest IS DISTINCT FROM $1 \
     OR transfer_serial IS DISTINCT FROM serial))) \
     ORDER BY updated_at, name";
const REAPPLY: &str = "UPDATE dns_zone SET serial = GREATEST(serial + 1, $2), \
     changed_in = pg_current_xact_id(), state = 'pending', updated_at = $3 \
     WHERE id = $1 AND state = 'active' AND NOT suspended \
     AND (transfer_digest IS DISTINCT FROM $4 OR transfer_serial IS DISTINCT FROM serial) \
     RETURNING serial";
const PENDING: &str = "pending";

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
    hostmaster: String,
    zones_dir: String,
    nameservers: Vec<String>,
}

impl Transfers {
    pub(crate) fn of(config: &DnsConfig, servers: &[Server]) -> Self {
        let mut nameservers = vec![config.nameserver.clone()];
        nameservers.extend(
            servers
                .iter()
                .filter(|server| server.active)
                .map(|server| server.nameserver.clone()),
        );
        Self {
            hostmaster: config.hostmaster.clone(),
            zones_dir: config.zones_dir.clone(),
            nameservers,
        }
    }

    pub(crate) fn nameservers(&self) -> &[String] {
        &self.nameservers
    }

    pub(crate) fn digest(&self) -> String {
        let mut hasher = Sha256::new();
        let mut line = |words: &[&str]| {
            hasher.update(words.join(" ").as_bytes());
            hasher.update(b"\n");
        };
        for (id, text) in [(ZONE_TEMPLATE, ZONE_TEXT), (INCLUDE_TEMPLATE, INCLUDE_TEXT)] {
            line(&["template", id, &hex(&Sha256::digest(text))]);
        }
        line(&["hostmaster", &self.hostmaster]);
        line(&["zones", &self.zones_dir]);
        for nameserver in &self.nameservers {
            line(&["nameserver", nameserver]);
        }
        hex(&hasher.finalize())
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
    let db = run.db();
    let now = run.scheduled_at();
    let request = run.request_id();
    secondary::drop_unlinked(&db, bind.links()?, now).await?;
    bind.settle(&db, &request).await?;
    let digest = bind.transfers(&db).await?.digest();
    let taken = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            TAKEN,
            [digest.as_str().into(), (now - LEFT_PENDING).into()],
        ))
        .await?;
    let mut failed = None;
    for row in taken {
        if started.elapsed() >= BUDGET {
            break;
        }
        let id: String = row.try_get("", "id")?;
        let state: String = row.try_get("", "state")?;
        let how = if state == PENDING {
            Taken::Pending
        } else {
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
            match bumped {
                Some(row) => Taken::Bumped(row.try_get("", "serial")?),
                None => continue,
            }
        };
        match bind.reapply(&db, &request, &id, how, now).await? {
            Reapplied::Done => {}
            Reapplied::Failed(error) => {
                failed.get_or_insert(error);
            }
            Reapplied::Held(error) => return Err(error),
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

    fn server(id: &str, nameserver: &str, addresses: &[&str], active: bool) -> Server {
        Server {
            id: id.to_owned(),
            key: KeyName::from(id.parse::<Id>().expect("an id")),
            nameserver: nameserver.to_owned(),
            addresses: addresses
                .iter()
                .map(|address| address.parse().expect("an address"))
                .collect(),
            active,
            sealed: String::new(),
        }
    }

    #[test]
    fn the_digest_follows_the_nameservers_in_their_order_and_never_a_key_or_an_address() {
        let config = DnsConfig {
            nameserver: "ns1.example.net".to_owned(),
            ..DnsConfig::default()
        };
        let alone = Transfers::of(&config, &[]);
        assert_eq!(alone.nameservers(), ["ns1.example.net"]);
        let digest = alone.digest();
        assert_eq!(digest.len(), 64);
        assert!(
            digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        assert_eq!(Transfers::of(&config, &[]).digest(), digest);
        for changed in [
            DnsConfig {
                nameserver: "ns2.example.net".to_owned(),
                ..config.clone()
            },
            DnsConfig {
                hostmaster: "dns.example.net".to_owned(),
                ..config.clone()
            },
            DnsConfig {
                zones_dir: "/srv/zones".to_owned(),
                ..config.clone()
            },
        ] {
            assert_ne!(Transfers::of(&changed, &[]).digest(), digest);
        }

        let first = server(
            "01J9Q3W6B1R8N5X2K4T7M0V9Z3",
            "ns2.example.net",
            &["198.51.100.7", "2001:db8::7"],
            true,
        );
        let second = server(
            "01J9Q3W6B1R8N5X2K4T7M0V9Z4",
            "ns3.example.net",
            &["203.0.113.9"],
            true,
        );
        let gone = server(
            "01J9Q3W6B1R8N5X2K4T7M0V9Z5",
            "ns4.example.net",
            &["192.0.2.1"],
            false,
        );
        let both = Transfers::of(&config, &[first.clone(), second.clone(), gone.clone()]);
        assert_eq!(
            both.nameservers(),
            ["ns1.example.net", "ns2.example.net", "ns3.example.net"]
        );
        let moved = server(
            "01J9Q3W6B1R8N5X2K4T7M0V9Z6",
            "ns2.example.net",
            &["192.0.2.7"],
            true,
        );
        assert_eq!(
            Transfers::of(&config, &[moved, second.clone()]).digest(),
            both.digest()
        );
        assert_eq!(
            Transfers::of(&config, &[first.clone(), second.clone()]).digest(),
            both.digest()
        );
        assert_ne!(
            Transfers::of(&config, &[second, first]).digest(),
            both.digest()
        );
        assert_eq!(Transfers::of(&config, &[gone]).digest(), digest);
    }
}
