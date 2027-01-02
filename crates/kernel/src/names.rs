use std::io;
use std::sync::Arc;

use keel_sdk::async_trait::async_trait;
use keel_sdk::system::{OwnNames, PanelNames};
use keel_sdk::{Db, KeelError, Result, SettingsSource};
use keel_types::Id;
use serde_json::Value;
use url::{Host, Url};

use crate::tls;

const HOSTS: &str = "/etc/hosts";
const RESOLVER: &str = "/etc/resolv.conf";

pub(crate) struct KnownNames {
    certificate: Option<Vec<String>>,
    addresses: Vec<&'static str>,
    settings: Arc<dyn SettingsSource>,
}

impl KnownNames {
    pub(crate) fn new(
        certificate: Option<Vec<String>>,
        addresses: Vec<&'static str>,
        settings: Arc<dyn SettingsSource>,
    ) -> Self {
        Self {
            certificate,
            addresses,
            settings,
        }
    }
}

#[async_trait]
impl PanelNames for KnownNames {
    async fn own(&self, db: &Db) -> Result<OwnNames> {
        let mut names = self
            .certificate
            .clone()
            .ok_or_else(|| unknown("the names of the certificate of the panel were not read"))?;
        names.extend(server_names().await?);
        for key in &self.addresses {
            let value = self
                .settings
                .resolve(key, Id::ROOT_ACCOUNT, db)
                .await?
                .ok_or_else(|| unknown(format!("the setting {key} is not defined")))?;
            names.extend(host_of(key, &value)?);
        }
        Ok(names.iter().filter_map(|name| plain(name)).collect())
    }

    fn named_by(&self, setting: &str, value: &Value) -> Result<Option<OwnNames>> {
        if !self.addresses.contains(&setting) {
            return Ok(None);
        }
        let host = host_of(setting, value)?;
        Ok(Some(host.as_deref().and_then(plain).into_iter().collect()))
    }
}

fn unknown(detail: impl Into<String>) -> KeelError {
    KeelError::internal("keel.error.internal").param("detail", detail.into())
}

fn host_of(setting: &str, value: &Value) -> Result<Option<String>> {
    let text = value
        .as_str()
        .ok_or_else(|| unknown(format!("the setting {setting} is not a text")))?
        .trim();
    if text.is_empty() {
        return Ok(None);
    }
    let host = |text: &str| {
        Url::parse(text)
            .ok()?
            .host_str()
            .filter(|host| !host.is_empty())
            .map(str::to_owned)
    };
    host(text)
        .or_else(|| host(&format!("https://{text}")))
        .map(Some)
        .ok_or_else(|| unknown(format!("the setting {setting} holds no address")))
}

fn plain(name: &str) -> Option<String> {
    let name = name.trim().trim_end_matches('.').to_lowercase();
    let (wildcard, rest) = match name.strip_prefix("*.") {
        Some(rest) => ("*.", rest),
        None => ("", name.as_str()),
    };
    match Host::parse(rest) {
        Ok(Host::Domain(domain)) => Some(format!("{wildcard}{}", domain.trim_end_matches('.'))),
        Ok(Host::Ipv4(_) | Host::Ipv6(_)) => None,
        Err(_) => Some(name).filter(|name| !name.is_empty()),
    }
}

async fn server_names() -> Result<Vec<String>> {
    let node = tls::host_name().ok_or_else(|| unknown("the server has no readable host name"))?;
    let (hosts, resolver) = (text_of(HOSTS).await?, text_of(RESOLVER).await?);
    Ok(full_names(&node, &hosts, &resolver))
}

async fn text_of(path: &str) -> Result<String> {
    match tokio::fs::read(path).await {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(unknown(format!("could not read {path}: {error}"))),
    }
}

fn full_names(node: &str, hosts: &str, resolver: &str) -> Vec<String> {
    let short = node.split('.').next().unwrap_or(node);
    let of_server = |name: &str| {
        name.split_once('.')
            .is_some_and(|(label, _)| label.eq_ignore_ascii_case(short))
    };
    let mut names = vec![node.to_owned()];
    for line in hosts.lines() {
        let line = line.split('#').next().unwrap_or_default();
        let listed: Vec<&str> = line.split_whitespace().skip(1).collect();
        if !listed.iter().any(|name| name.eq_ignore_ascii_case(node)) {
            continue;
        }
        names.extend(
            listed
                .iter()
                .enumerate()
                .filter(|(index, name)| (*index == 0 && name.contains('.')) || of_server(name))
                .map(|(_, name)| (*name).to_owned()),
        );
    }
    if !node.contains('.') {
        for line in resolver.lines() {
            let mut words = line.split_whitespace();
            if matches!(words.next(), Some("search" | "domain")) {
                names.extend(words.map(|domain| format!("{node}.{domain}")));
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use sea_orm::DatabaseConnection;
    use serde_json::json;

    use super::*;

    const ADDRESS: &str = "probe.address";

    struct Stored(Option<Value>);

    #[async_trait]
    impl SettingsSource for Stored {
        async fn resolve(&self, _: &str, _: Id, _: &Db) -> Result<Option<Value>> {
            Ok(self.0.clone())
        }
    }

    fn known(certificate: Option<&[&str]>, address: Option<Value>) -> KnownNames {
        KnownNames::new(
            certificate.map(|names| names.iter().map(|name| (*name).to_owned()).collect()),
            vec![ADDRESS],
            Arc::new(Stored(address)),
        )
    }

    async fn own(names: &KnownNames) -> Result<OwnNames> {
        names
            .own(&Db::from_connection(DatabaseConnection::Disconnected))
            .await
    }

    #[tokio::test]
    async fn the_own_names_are_of_the_certificate_the_server_and_the_address() {
        let names = known(
            Some(&["Panel.Example", "*.Cloud.Example", "192.0.2.1"]),
            Some(json!("https://панель.example.:1500/")),
        );
        let own = own(&names).await.expect("the names");
        let node = tls::host_name().expect("the host name");
        for name in [
            "panel.example",
            "a.cloud.example",
            "xn--80aksgi6f.example",
            &node,
        ] {
            assert!(own.holds(name), "{name} in {own:?}");
        }
        for name in ["192.0.2.1", "client.example"] {
            assert!(!own.holds(name), "{name} in {own:?}");
        }
    }

    #[tokio::test]
    async fn a_name_that_cannot_be_told_is_an_error_and_not_an_empty_list() {
        let none: &[&str] = &[];
        for (certificate, address) in [
            (None, Some(json!(""))),
            (Some(none), None),
            (Some(none), Some(json!(7))),
            (Some(none), Some(json!("the panel of ours"))),
        ] {
            let names = known(certificate, address.clone());
            assert!(own(&names).await.is_err(), "{certificate:?} {address:?}");
        }
    }

    #[test]
    fn only_a_setting_with_an_address_of_the_panel_names_it() {
        let names = known(Some(&[]), None);
        let other = names.named_by("probe.other", &json!("a.example"));
        assert_eq!(other.unwrap(), None);
        let empty = names.named_by(ADDRESS, &json!(" "));
        assert_eq!(empty.unwrap(), Some(OwnNames::default()));
        for address in [
            "https://Panel.Example",
            "http://panel.example.:8443/keel",
            "panel.example",
            "panel.example:1500",
            "https://someone@panel.example/?a=b",
        ] {
            let named = names.named_by(ADDRESS, &json!(address)).unwrap().unwrap();
            assert!(named.holds("panel.example"), "{address}: {named:?}");
        }
        for address in [json!("the panel of ours"), json!(null)] {
            assert!(names.named_by(ADDRESS, &address).is_err(), "{address}");
        }
    }

    #[test]
    fn the_full_name_of_the_server_comes_from_its_own_files() {
        let hosts = "127.0.0.1 localhost
127.0.1.1\tSrv1.Example.com srv1 # srv1.comment.example
192.0.2.7 other.example.com other
# 192.0.2.8 srv1.old.example srv1
192.0.2.9 box.example.net srv1 srv1.lan client.example
";
        let resolver = "nameserver 192.0.2.53\nsearch one.example two.example\n";
        assert_eq!(
            full_names("srv1", hosts, resolver),
            [
                "srv1",
                "Srv1.Example.com",
                "box.example.net",
                "srv1.lan",
                "srv1.one.example",
                "srv1.two.example",
            ]
        );
        assert_eq!(
            full_names("srv1.example.com", "", resolver),
            ["srv1.example.com"]
        );
        assert_eq!(full_names("srv1", "", ""), ["srv1"]);
    }
}
