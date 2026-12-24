use std::str::FromStr;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::chrono::{self, DateTime, Utc};
use keel::sdk::futures::{StreamExt, stream};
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
use crate::secondary::{self, ADOPT, FEATURE, MODULE, Server};
use crate::settings::NsSettings;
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
const REACHING: usize = 16;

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
    mname: String,
    open: bool,
}

impl Transfers {
    pub(crate) fn of(config: &DnsConfig, servers: &[Server], settings: &NsSettings) -> Self {
        let nameservers = if settings.nameservers.is_empty() {
            let mut nameservers = vec![config.nameserver.clone()];
            nameservers.extend(
                servers
                    .iter()
                    .filter(|server| server.active && !server.nameserver.is_empty())
                    .map(|server| server.nameserver.clone()),
            );
            nameservers
        } else {
            settings.nameservers.clone()
        };
        let mname = settings
            .soa_name
            .clone()
            .or_else(|| settings.nameservers.first().cloned())
            .unwrap_or_else(|| config.nameserver.clone());
        Self {
            hostmaster: settings
                .rname()
                .unwrap_or_else(|| config.hostmaster.clone()),
            zones_dir: config.zones_dir.clone(),
            nameservers,
            mname,
            open: servers.iter().any(|server| server.active),
        }
    }

    pub(crate) fn nameservers(&self) -> &[String] {
        &self.nameservers
    }

    pub(crate) fn mname(&self) -> &str {
        &self.mname
    }

    pub(crate) fn hostmaster(&self) -> &str {
        &self.hostmaster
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
        if self.nameservers.first() != Some(&self.mname) {
            line(&["soa", &self.mname]);
        }
        if self.open != (self.nameservers.len() > 1) {
            line(&["transfers", if self.open { "open" } else { "closed" }]);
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
    let dropped = secondary::drop_unlinked(&db, bind.links()?, now).await;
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
    let adopted = if bind.allows(FEATURE)? && !bind.degraded(MODULE)? {
        adopt(bind, run, &db, now).await
    } else {
        Ok(())
    };
    dropped?;
    adopted?;
    failed.map_or(Ok(()), Err)
}

async fn adopt(bind: &BindProvider, run: &JobRun, db: &Db, now: DateTime<Utc>) -> Result<()> {
    let Some(links) = bind.links()? else {
        return Ok(());
    };
    let invites = secondary::invites(db).await?;
    if invites.is_empty() {
        return Ok(());
    }
    let listed = links.listed(db).await?;
    let waiting = secondary::waiting(db, invites, &listed, now).await?;
    let reached: Vec<_> = stream::iter(waiting.into_iter().take(REACHING))
        .map(|(invite, link)| async move {
            let addresses = secondary::reach(&link).await;
            (invite, link, addresses)
        })
        .buffer_unordered(REACHING)
        .collect()
        .await;
    let mut failed = None;
    for (invite, link, addresses) in reached {
        let done = match addresses {
            Some(addresses) => run
                .invoke(ADOPT, json!({ "peer": link.id, "addresses": addresses }))
                .await
                .map(drop),
            None => secondary::unaddressed(db, &invite, &link).await,
        };
        if let Err(error) = done {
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
    fn the_digest_without_settings_is_the_digest_of_today() {
        let config = DnsConfig {
            nameserver: "ns1.example.net".to_owned(),
            hostmaster: "hostmaster.example.net".to_owned(),
            ..DnsConfig::default()
        };
        let servers = [
            server(
                "01J9Q3W6B1R8N5X2K4T7M0V9Z3",
                "ns2.example.net",
                &["198.51.100.7"],
                true,
            ),
            server(
                "01J9Q3W6B1R8N5X2K4T7M0V9Z5",
                "ns4.example.net",
                &["192.0.2.1"],
                false,
            ),
        ];
        assert_eq!(
            Transfers::of(&config, &servers, &NsSettings::default()).digest(),
            "ec0745f8b341ba9115e1cf643ea9a5619ccc578878d3a246ea8b854001be4efe"
        );
    }

    #[test]
    fn the_digest_follows_the_nameservers_in_their_order_and_never_a_key_or_an_address() {
        let config = DnsConfig {
            nameserver: "ns1.example.net".to_owned(),
            ..DnsConfig::default()
        };
        let none = NsSettings::default();
        let alone = Transfers::of(&config, &[], &none);
        assert_eq!(alone.nameservers(), ["ns1.example.net"]);
        let digest = alone.digest();
        assert_eq!(digest.len(), 64);
        assert!(
            digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        assert_eq!(Transfers::of(&config, &[], &none).digest(), digest);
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
            assert_ne!(Transfers::of(&changed, &[], &none).digest(), digest);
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
        let both = Transfers::of(
            &config,
            &[first.clone(), second.clone(), gone.clone()],
            &none,
        );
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
            Transfers::of(&config, &[moved, second.clone()], &none).digest(),
            both.digest()
        );
        assert_eq!(
            Transfers::of(&config, &[first.clone(), second.clone()], &none).digest(),
            both.digest()
        );
        assert_ne!(
            Transfers::of(&config, &[second, first], &none).digest(),
            both.digest()
        );
        assert_eq!(Transfers::of(&config, &[gone], &none).digest(), digest);
    }

    fn listed(names: &[&str], hostmaster: &str, soa_name: &str) -> NsSettings {
        NsSettings::kept(
            names.iter().map(|name| (*name).to_owned()).collect(),
            hostmaster,
            soa_name,
        )
    }

    #[test]
    fn a_set_list_is_exactly_the_ns_in_order_and_adds_no_server_name() {
        let config = DnsConfig {
            nameserver: "ns1.example.net".to_owned(),
            ..DnsConfig::default()
        };
        let servers = [
            server(
                "01J9Q3W6B1R8N5X2K4T7M0V9Z3",
                "ns2.example.net",
                &["198.51.100.7"],
                true,
            ),
            server("01J9Q3W6B1R8N5X2K4T7M0V9Z4", "", &["203.0.113.9"], true),
        ];
        let old = Transfers::of(&config, &servers, &NsSettings::default());
        assert_eq!(old.nameservers(), ["ns1.example.net", "ns2.example.net"]);
        let set = listed(&["ns2.globalart.dev", "ns1.globalart.dev"], "", "");
        let transfers = Transfers::of(&config, &servers, &set);
        assert_eq!(
            transfers.nameservers(),
            ["ns2.globalart.dev", "ns1.globalart.dev"]
        );
        let renamed = [server(
            "01J9Q3W6B1R8N5X2K4T7M0V9Z3",
            "ns9.example.net",
            &["198.51.100.7"],
            true,
        )];
        assert_eq!(
            transfers.digest(),
            Transfers::of(&config, &renamed, &set).digest()
        );
        assert_ne!(transfers.digest(), old.digest());
        assert_ne!(
            transfers.digest(),
            Transfers::of(&config, &[], &set).digest()
        );
    }

    #[test]
    fn a_server_without_a_name_adds_no_ns_and_still_opens_the_transfers() {
        let config = DnsConfig {
            nameserver: "ns1.example.net".to_owned(),
            ..DnsConfig::default()
        };
        let none = NsSettings::default();
        let unnamed = [server(
            "01J9Q3W6B1R8N5X2K4T7M0V9Z4",
            "",
            &["203.0.113.9"],
            true,
        )];
        let alone = Transfers::of(&config, &[], &none);
        let with = Transfers::of(&config, &unnamed, &none);
        assert_eq!(with.nameservers(), ["ns1.example.net"]);
        assert_ne!(with.digest(), alone.digest());
        let named = [
            server(
                "01J9Q3W6B1R8N5X2K4T7M0V9Z3",
                "ns2.example.net",
                &["198.51.100.7"],
                true,
            ),
            unnamed[0].clone(),
        ];
        assert_eq!(
            Transfers::of(&config, &named, &none).digest(),
            Transfers::of(&config, &named[..1], &none).digest()
        );
    }

    #[test]
    fn the_soa_name_defaults_to_the_first_name_server_and_the_config_while_the_list_is_empty() {
        let config = DnsConfig {
            nameserver: "ns1.example.net".to_owned(),
            hostmaster: "hostmaster.example.net".to_owned(),
            ..DnsConfig::default()
        };
        let none = Transfers::of(&config, &[], &NsSettings::default());
        assert_eq!(none.mname(), "ns1.example.net");
        assert_eq!(none.hostmaster(), "hostmaster.example.net");
        let first = Transfers::of(&config, &[], &listed(&["ns1.globalart.dev"], "", ""));
        assert_eq!(first.mname(), "ns1.globalart.dev");
        let hidden = Transfers::of(
            &config,
            &[],
            &listed(
                &["ns1.globalart.dev"],
                "first.last@globalart.dev",
                "hidden.globalart.dev",
            ),
        );
        assert_eq!(hidden.mname(), "hidden.globalart.dev");
        assert_eq!(hidden.hostmaster(), r"first\.last.globalart.dev");
        assert_ne!(
            hidden.digest(),
            Transfers::of(
                &config,
                &[],
                &listed(&["ns1.globalart.dev"], "first.last@globalart.dev", "")
            )
            .digest()
        );
        let named_as_config = Transfers::of(&config, &[], &listed(&[], "", "ns1.example.net"));
        assert_eq!(named_as_config.digest(), none.digest());
    }
}
